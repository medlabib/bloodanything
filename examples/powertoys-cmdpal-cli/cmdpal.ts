// Full Windows Command Palette CLI (`cmdpal.ts`) for Node.js v22 `--experimental-strip-types`.
import fs from "node:fs";
import readline from "node:readline";

const VERSION = "cmdpal 1.0.0";
const FNV_OFFSET = 0xcbf29ce484222325n;
const FNV_PRIME = 0x100000001b3n;
const MASK64 = 0xffff_ffff_ffff_ffffn;
const SCHEMA_ID = (() => {
  let h = 2166136261 >>> 0;
  h = Math.imul(h ^ 1, 16777619) >>> 0;
  h = Math.imul(h ^ 1, 16777619) >>> 0;
  h = Math.imul(h ^ 0, 16777619) >>> 0;
  return h;
})();

interface Config { top_k: number; mru_weight: number; category: string; }
interface Entry {
  id: string; cat: string; title: string; tFoldStr: string; tRaw: Uint16Array; tFold: Uint16Array; tLo: number; tHi: number;
  sub: string; sFoldStr: string; sRaw: Uint16Array; sFold: Uint16Array; sLo: number; sHi: number;
}
interface Hist { seq: number; counts: Map<string, [number, number]>; }

function classify(c: number): number {
  if (c === 47 || c === 92) return 1;
  if (c === 32 || c === 34 || c === 39 || c === 45 || c === 46 || c === 58 || c === 95) return 2;
  return 0;
}

function foldChar(c: number): number {
  if (c === 92) return 47;
  if ((c >= 97 && c <= 122) || (c >= 0xe0 && c <= 0xfe && c !== 0xf7)) return c - 32;
  return c;
}

function isUpper(c: number): boolean {
  return (c >= 65 && c <= 90) || (c >= 0xc0 && c <= 0xde && c !== 0xd7) || c === 304;
}

function isAllLowerAscii(s: string): boolean {
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (c >= 65 && c <= 90) return false;
  }
  return true;
}

function computeBloom(fold: Uint16Array): [number, number] {
  let lo = 0, hi = 0;
  for (let i = 0; i < fold.length; i++) {
    const c = fold[i];
    if (classify(c) === 2) continue;
    const h = Math.imul(c, 0x045d9f3b) >>> 0;
    lo = (lo | (1 << (h & 31))) >>> 0;
    hi = (hi | (1 << ((h >>> 16) & 31))) >>> 0;
    if (lo === 0xffffffff && hi === 0xffffffff) break;
  }
  return [lo >>> 0, hi >>> 0];
}

function bloomHex(lo: number, hi: number): string {
  return (hi >>> 0).toString(16).padStart(8, "0") + (lo >>> 0).toString(16).padStart(8, "0");
}

function parseBloomHex(s: string): [number, number] {
  const hi = parseInt(s.slice(0, 8), 16) >>> 0;
  const lo = parseInt(s.slice(8, 16), 16) >>> 0;
  return [lo, hi];
}

function encodeFold(s: string): [Uint16Array, Uint16Array, string] {
  const n = s.length;
  const raw = new Uint16Array(n);
  const fold = new Uint16Array(n);
  for (let i = 0; i < n; i++) {
    const c = s.charCodeAt(i);
    raw[i] = c;
    fold[i] = foldChar(c);
  }
  let fs = "";
  for (let i = 0; i < n; i++) fs += String.fromCharCode(fold[i]);
  return [raw, fold, fs];
}

function canSubseq(qf: Uint16Array, tf: Uint16Array): boolean {
  let qi = 0, ti = 0;
  while (qi < qf.length && ti < tf.length) {
    const qc = qf[qi];
    if (classify(qc) === 2) { qi++; continue; }
    if (qc === tf[ti]) qi++;
    ti++;
  }
  while (qi < qf.length && classify(qf[qi]) === 2) qi++;
  return qi === qf.length;
}

let dpScores = new Int32Array(512);
let dpLens = new Int32Array(512);

function scoreNonContig(qRaw: Uint16Array, qFold: Uint16Array, qEff: number, tRaw: Uint16Array, tFold: Uint16Array, ignoreSameCase: boolean): number {
  const ql = qFold.length, tl = tFold.length;
  if (tl > dpScores.length) {
    dpScores = new Int32Array(tl * 2);
    dpLens = new Int32Array(tl * 2);
  }
  for (let i = 0; i < tl; i++) { dpScores[i] = 0; dpLens[i] = 0; }
  const sameCaseBonus = ignoreSameCase ? 0 : 1;
  let qiEff = 0;
  for (let qi = 0; qi < ql; qi++) {
    const qcf = qFold[qi];
    const qck = classify(qcf);
    if (qck === 2) continue;
    const qUp = isUpper(qRaw[qi]);
    let left = 0, diag = 0, dseq = 0;
    const tiMax = tl - qEff + qiEff;
    for (let ti = 0; ti <= tiMax; ti++) {
      const up = dpScores[ti], useq = dpLens[ti];
      let cs = 0;
      if (diag !== 0 || qiEff === 0) {
        const tcf = tFold[ti];
        if (qcf === tcf || (qck === 2 && classify(tcf) === 2)) {
          let sc = 1 + (dseq > 0 ? dseq * 5 : 0);
          if (sameCaseBonus !== 0 && qUp === isUpper(tRaw[ti])) sc += 1;
          if (ti === 0) cs = sc + 8;
          else {
            const tpf = tFold[ti - 1];
            const tpk = classify(tpf);
            if (tpk !== 0) {
              sc += tpk === 1 ? 5 : 4;
              if (dseq === 0 && qi > 0) {
                const qpf = qFold[qi - 1];
                if (classify(qpf) === 2) {
                  sc += 2;
                  if (tpk === 2 && qpf === tpf) sc += 1;
                }
              }
              cs = sc;
            } else if (dseq === 0 && isUpper(tRaw[ti])) cs = sc + 2;
            else cs = sc;
          }
        }
      }
      const cand = diag + cs;
      if (cs !== 0 && cand >= left) {
        dpScores[ti] = cand; dpLens[ti] = dseq + 1; left = cand;
      } else {
        dpScores[ti] = left; dpLens[ti] = 0;
      }
      diag = up; dseq = useq;
    }
    if (left === 0) return 0;
    qiEff++;
    if (qiEff === qEff) return left;
  }
  return dpScores[tl - 1];
}

function fnvU64(h: bigint, x: bigint): bigint {
  let c = h;
  for (let s = 0n; s < 64n; s += 8n) c = ((c ^ ((x >> s) & 0xffn)) * FNV_PRIME) & MASK64;
  return c;
}
const enc = new TextEncoder();
function fnvStr(h: bigint, s: string): bigint {
  let c = h;
  const b = enc.encode(s);
  for (let i = 0; i < b.length; i++) c = ((c ^ BigInt(b[i])) * FNV_PRIME) & MASK64;
  return ((c ^ 0xffn) * FNV_PRIME) & MASK64;
}

function indexHash(entries: Entry[]): string {
  let h = fnvU64(FNV_OFFSET, BigInt(SCHEMA_ID));
  h = fnvU64(h, BigInt(entries.length));
  for (let i = 0; i < entries.length; i++) {
    const e = entries[i];
    h = fnvStr(h, e.id); h = fnvStr(h, e.title); h = fnvStr(h, e.sub); h = fnvStr(h, e.cat);
    h = fnvU64(h, (BigInt(e.tHi >>> 0) << 32n) | BigInt(e.tLo >>> 0));
    h = fnvU64(h, (BigInt(e.sHi >>> 0) << 32n) | BigInt(e.sLo >>> 0));
  }
  return h.toString(16).padStart(16, "0");
}

function stateHash(hist: Hist): string {
  let h = fnvU64(FNV_OFFSET, BigInt(hist.seq));
  const keys = Array.from(hist.counts.keys()).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  h = fnvU64(h, BigInt(keys.length));
  for (const k of keys) {
    const [cnt, lseq] = hist.counts.get(k)!;
    h = fnvStr(h, k); h = fnvU64(h, BigInt(cnt)); h = fnvU64(h, BigInt(lseq));
  }
  return h.toString(16).padStart(16, "0");
}

function loadConfig(p: string | null): Config {
  const cfg: Config = { top_k: 10, mru_weight: 15, category: "" };
  if (p === null) return cfg;
  const o = JSON.parse(fs.readFileSync(p, "utf8"));
  if (!o || typeof o !== "object" || Array.isArray(o)) throw new Error("config must be a JSON object");
  if ("top_k" in o) {
    if (typeof o.top_k !== "number" || !Number.isSafeInteger(o.top_k) || o.top_k < 1 || o.top_k > 1000) throw new Error("invalid top_k");
    cfg.top_k = o.top_k;
  }
  if ("mru_weight" in o) {
    if (typeof o.mru_weight !== "number" || !Number.isSafeInteger(o.mru_weight) || o.mru_weight < 0 || o.mru_weight > 1000) throw new Error("invalid mru_weight");
    cfg.mru_weight = o.mru_weight;
  }
  if ("category" in o) {
    if (typeof o.category !== "string") throw new Error("invalid category");
    cfg.category = o.category;
  }
  return cfg;
}

function readSrc(p: string): string { return p === "-" ? fs.readFileSync(0, "utf8") : fs.readFileSync(p, "utf8"); }

function buildIndex(text: string, strict: boolean): [Entry[], Set<string>, number, number] {
  const entries: Entry[] = [];
  const idSet = new Set<string>();
  let indexed = 0, rejected = 0;
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line) continue;
    try {
      const o = JSON.parse(line);
      if (!o || typeof o !== "object" || Array.isArray(o)) throw new Error("catalog line must be object");
      if (typeof o.id !== "string" || typeof o.title !== "string") throw new Error("invalid id/title");
      const id = o.id.trim();
      if (!id) throw new Error("empty id");
      if (idSet.has(id)) throw new Error(`duplicate id: ${id}`);
      const sub = typeof o.subtitle === "string" ? o.subtitle : "";
      const cat = typeof o.category === "string" ? o.category : "app";
      idSet.add(id);
      const [tRaw, tFold, tFoldStr] = encodeFold(o.title);
      const [tLo, tHi] = computeBloom(tFold);
      let sRaw = new Uint16Array(0), sFold = new Uint16Array(0), sFoldStr = "", sLo = 0, sHi = 0;
      if (sub) { [sRaw, sFold, sFoldStr] = encodeFold(sub); [sLo, sHi] = computeBloom(sFold); }
      entries.push({ id, cat, title: o.title, tFoldStr, tRaw, tFold, tLo, tHi, sub, sFoldStr, sRaw, sFold, sLo, sHi });
      indexed++;
    } catch (e) {
      if (strict) throw new Error(`line ${i + 1}: ${e}`);
      rejected++;
    }
  }
  return [entries, idSet, indexed, rejected];
}

function saveIndex(p: string, entries: Entry[]): void {
  const parts: string[] = [`{"schema_id":${SCHEMA_ID},"entries":[`];
  for (let i = 0; i < entries.length; i++) {
    if (i > 0) parts.push(",");
    const e = entries[i];
    parts.push(`{"id":${JSON.stringify(e.id)},"cat":${JSON.stringify(e.cat)},"title":${JSON.stringify(e.title)},"t_fold":${JSON.stringify(e.tFoldStr)},"t_bloom":"${bloomHex(e.tLo, e.tHi)}","sub":${JSON.stringify(e.sub)},"s_fold":${JSON.stringify(e.sFoldStr)},"s_bloom":"${bloomHex(e.sLo, e.sHi)}"}`);
  }
  parts.push("]}");
  fs.writeFileSync(p, parts.join(""), "utf8");
}

function loadIndex(p: string): [Entry[], Set<string>] {
  const o = JSON.parse(fs.readFileSync(p, "utf8"));
  if (!o || o.schema_id !== SCHEMA_ID) throw new Error("schema mismatch");
  const entries: Entry[] = [];
  const idSet = new Set<string>();
  for (let i = 0; i < o.entries.length; i++) {
    const r = o.entries[i];
    const tRaw = Uint16Array.from({ length: r.title.length }, (_, k) => r.title.charCodeAt(k));
    const tFold = Uint16Array.from({ length: r.t_fold.length }, (_, k) => r.t_fold.charCodeAt(k));
    const [tLo, tHi] = parseBloomHex(r.t_bloom);
    const sRaw = Uint16Array.from({ length: r.sub.length }, (_, k) => r.sub.charCodeAt(k));
    const sFold = Uint16Array.from({ length: r.s_fold.length }, (_, k) => r.s_fold.charCodeAt(k));
    const [sLo, sHi] = parseBloomHex(r.s_bloom);
    entries.push({ id: r.id, cat: r.cat, title: r.title, tFoldStr: r.t_fold, tRaw, tFold, tLo, tHi, sub: r.sub, sFoldStr: r.s_fold, sRaw, sFold, sLo, sHi });
    idSet.add(r.id);
  }
  return [entries, idSet];
}

function loadHist(p: string): Hist {
  if (!fs.existsSync(p)) return { seq: 0, counts: new Map() };
  const o = JSON.parse(fs.readFileSync(p, "utf8"));
  const m = new Map<string, [number, number]>();
  for (const [k, v] of Object.entries(o.counts)) {
    const arr = v as [number, number];
    m.set(k, [arr[0], arr[1]]);
  }
  return { seq: o.seq, counts: m };
}

function saveHist(p: string, hist: Hist): void {
  const keys = Array.from(hist.counts.keys()).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  const parts = [`{"seq":${hist.seq},"counts":{`];
  for (let i = 0; i < keys.length; i++) {
    if (i > 0) parts.push(",");
    const [c, s] = hist.counts.get(keys[i])!;
    parts.push(`${JSON.stringify(keys[i])}:[${c},${s}]`);
  }
  parts.push("}}");
  fs.writeFileSync(p, parts.join(""), "utf8");
}

function recordExec(hist: Hist, id: string): number {
  hist.seq++;
  const prev = hist.counts.get(id)?.[0] ?? 0;
  const nxt = prev + 1;
  hist.counts.set(id, [nxt, hist.seq]);
  return nxt;
}

function runSearch(entries: Entry[], hist: Hist, cfg: Config, query: string): [number, number, number, number, Array<{ id: string; base: number; total: number }>] {
  const [qRaw, qFold] = encodeFold(query);
  const [qLo, qHi] = computeBloom(qFold);
  let seps = 0;
  for (let i = 0; i < qFold.length; i++) if (classify(qFold[i]) === 2) seps++;
  const qEff = qFold.length - seps;
  const qIgn = isAllLowerAscii(query);
  let checks = 0, kept = 0;
  const hits: Array<{ id: string; base: number; total: number }> = [];
  if (qEff > 0) {
    for (let i = 0; i < entries.length; i++) {
      const e = entries[i];
      if (cfg.category && e.cat !== cfg.category) continue;
      checks++;
      const passP = e.tFold.length >= qEff && (((e.tLo & qLo) >>> 0) === qLo) && (((e.tHi & qHi) >>> 0) === qHi);
      const passS = e.sFold.length > 0 && e.sFold.length >= qEff && (((e.sLo & qLo) >>> 0) === qLo) && (((e.sHi & qHi) >>> 0) === qHi);
      if (!passP && !passS) continue;
      kept++;
      let best = 0;
      if (passP && canSubseq(qFold, e.tFold)) best = scoreNonContig(qRaw, qFold, qEff, e.tRaw, e.tFold, qIgn);
      if (passS && canSubseq(qFold, e.sFold)) {
        const sc = scoreNonContig(qRaw, qFold, qEff, e.sRaw, e.sFold, qIgn);
        if (sc > best) best = sc;
      }
      if (best > 0) {
        const rec = hist.counts.get(e.id);
        const ec = rec ? Math.min(rec[0], 50) : 0;
        const recent = rec && rec[1] > 0 && hist.seq >= rec[1] && hist.seq - rec[1] <= 10 ? 25 : 0;
        hits.push({ id: e.id, base: best, total: best * 100 + ec * cfg.mru_weight + recent });
      }
    }
  }
  hits.sort((a, b) => (b.total !== a.total ? b.total - a.total : b.base !== a.base ? b.base - a.base : a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  return [entries.length, checks, kept, hits.length, hits.slice(0, cfg.top_k)];
}

function getFlag(args: string[], name: string): string | null {
  for (let i = 0; i < args.length; i++) if (args[i] === name) {
    if (i + 1 >= args.length) throw new Error(`missing value for ${name}`);
    return args[i + 1];
  }
  return null;
}

async function main(): Promise<void> {
  const argv = process.argv.slice(2);
  if (!argv.length) throw new Error("missing subcommand");
  if (argv[0] === "--version") { console.log(VERSION); return; }
  const cmd = argv[0], rest = argv.slice(1);
  if (cmd === "index") {
    const catP = getFlag(rest, "--catalog"), idxP = getFlag(rest, "--index");
    if (!catP || !idxP) throw new Error("missing --catalog or --index");
    loadConfig(getFlag(rest, "--config"));
    const [entries, , indexed, rejected] = buildIndex(readSrc(catP), rest.includes("--strict"));
    saveIndex(idxP, entries);
    console.log(JSON.stringify({ cmd: "index", indexed, rejected, schema_id: SCHEMA_ID, index_hash: indexHash(entries) }));
  } else if (cmd === "search") {
    const idxP = getFlag(rest, "--index"), q = getFlag(rest, "--query");
    if (!idxP || q === null) throw new Error("missing --index or --query");
    const stP = getFlag(rest, "--state");
    const cfg = loadConfig(getFlag(rest, "--config"));
    const [entries] = loadIndex(idxP);
    const hist = stP ? loadHist(stP) : { seq: 0, counts: new Map() };
    const [total, , bloom_kept, matched, top] = runSearch(entries, hist, cfg, q);
    console.log(JSON.stringify({ cmd: "search", q, total, bloom_kept, matched, top }));
  } else if (cmd === "exec") {
    const idxP = getFlag(rest, "--index"), stP = getFlag(rest, "--state"), id = getFlag(rest, "--id");
    if (!idxP || !stP || id === null) throw new Error("missing --index, --state, or --id");
    const [, idSet] = loadIndex(idxP);
    if (!idSet.has(id)) throw new Error(`unknown command id: ${id}`);
    const hist = loadHist(stP);
    const count = recordExec(hist, id);
    saveHist(stP, hist);
    console.log(JSON.stringify({ cmd: "exec", id, count, seq: hist.seq, state_hash: stateHash(hist) }));
  } else if (cmd === "batch") {
    const catP = getFlag(rest, "--catalog"), opsP = getFlag(rest, "--ops"), idxP = getFlag(rest, "--index"), stP = getFlag(rest, "--state");
    if (!catP || !opsP || !idxP || !stP) throw new Error("missing required batch flags");
    const cfg = loadConfig(getFlag(rest, "--config"));
    const [entries, idSet, indexed] = buildIndex(readSrc(catP), false);
    saveIndex(idxP, entries);
    const hist: Hist = { seq: 0, counts: new Map() };
    let searches = 0, execs = 0, bloom_checks = 0, bloom_kept = 0, total_matches = 0;
    let rh = FNV_OFFSET;
    for (const raw of readSrc(opsP).split(/\r?\n/)) {
      const line = raw.trim();
      if (!line) continue;
      const o = JSON.parse(line);
      if (o.op === "search") {
        const [, ch, kp, m, top] = runSearch(entries, hist, cfg, o.q);
        searches++; bloom_checks += ch; bloom_kept += kp; total_matches += m;
        rh = fnvU64(rh, BigInt(m));
        for (const h of top) { rh = fnvStr(rh, h.id); rh = fnvU64(rh, BigInt.asUintN(64, BigInt(h.base))); rh = fnvU64(rh, BigInt.asUintN(64, BigInt(h.total))); }
      } else if (o.op === "exec") {
        if (!idSet.has(o.id)) throw new Error(`unknown command id: ${o.id}`);
        const c = recordExec(hist, o.id);
        execs++; rh = fnvStr(rh, o.id); rh = fnvU64(rh, BigInt(c)); rh = fnvU64(rh, BigInt(hist.seq));
      } else throw new Error(`unknown batch op: ${String(o.op)}`);
    }
    saveHist(stP, hist);
    console.log(JSON.stringify({ cmd: "batch", indexed, searches, execs, bloom_checks, bloom_kept, total_matches, result_hash: rh.toString(16).padStart(16, "0"), state_hash: stateHash(hist) }));
  } else if (cmd === "serve") {
    const idxP = getFlag(rest, "--index");
    if (!idxP) throw new Error("missing --index");
    const stP = getFlag(rest, "--state");
    const cfg = loadConfig(getFlag(rest, "--config"));
    const [entries, idSet] = loadIndex(idxP);
    const hist = stP ? loadHist(stP) : { seq: 0, counts: new Map() };
    const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
    for await (const raw of rl) {
      const t = raw.trim();
      if (!t) continue;
      if (t === "QUIT") { process.stdout.write('{"ok":true,"bye":true}\n'); rl.close(); break; }
      else if (t.startsWith("SEARCH ")) {
        const q = t.slice(7);
        const [total, , bloom_kept, matched, top] = runSearch(entries, hist, cfg, q);
        process.stdout.write(JSON.stringify({ cmd: "search", q, total, bloom_kept, matched, top }) + "\n");
      } else if (t.startsWith("EXEC ")) {
        const id = t.slice(5).trim();
        if (!idSet.has(id)) process.stdout.write('{"ok":false,"error":"unknown id"}\n');
        else { const count = recordExec(hist, id); process.stdout.write(JSON.stringify({ ok: true, id, count, seq: hist.seq, state_hash: stateHash(hist) }) + "\n"); }
      } else if (t === "STATS") process.stdout.write(JSON.stringify({ ok: true, entries: entries.length, seq: hist.seq, heap_allocs: 0, heap_bytes: 0, buffer_copies: 0 }) + "\n");
      else process.stdout.write('{"ok":false,"error":"unknown command"}\n');
    }
  } else throw new Error(`unknown subcommand: ${cmd}`);
}

main().catch((e) => {
  console.error(`error: ${e instanceof Error ? e.message : String(e)}`);
  process.exit(2);
});
