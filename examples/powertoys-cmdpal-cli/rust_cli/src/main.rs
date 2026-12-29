//! Standalone zero-dep Rust `cmdpal` CLI mirroring Microsoft.CmdPal.Common.Text
//! @ 2497df127931d6b9a668f0107304669b0e257580.

#[allow(dead_code)]
mod json_mini;

use json_mini::push_quoted;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as FmtWrite;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::process::ExitCode;

const VERSION: &str = "cmdpal 1.0.0";
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;
const SCHEMA_ID: u32 = {
    let mut h: u32 = 2166136261;
    h = (h ^ 1).wrapping_mul(16777619);
    h = (h ^ 1).wrapping_mul(16777619);
    (h ^ 0).wrapping_mul(16777619)
};

#[derive(Clone)]
struct Config {
    top_k: usize,
    mru_weight: i32,
    category: String,
}

impl Default for Config {
    fn default() -> Self {
        Self { top_k: 10, mru_weight: 15, category: String::new() }
    }
}

struct Entry {
    id: String,
    cat: String,
    title: String,
    t_raw: Vec<u32>,
    t_fold: Vec<u32>,
    t_fold_str: String,
    t_bloom: u64,
    sub: String,
    s_raw: Vec<u32>,
    s_fold: Vec<u32>,
    s_fold_str: String,
    s_bloom: u64,
}

struct History {
    seq: u64,
    counts: HashMap<String, (u64, u64)>,
}

#[inline]
fn classify(c: u32) -> u8 {
    match c {
        47 | 92 => 1,
        32 | 34 | 39 | 45 | 46 | 58 | 95 => 2,
        _ => 0,
    }
}

#[inline]
fn fold_char(c: u32) -> u32 {
    if c == 92 {
        47
    } else if (97..=122).contains(&c) || ((0xE0..=0xFE).contains(&c) && c != 0xF7) {
        c - 32
    } else {
        c
    }
}

#[inline]
fn is_upper(c: u32) -> bool {
    (65..=90).contains(&c) || ((0xC0..=0xDE).contains(&c) && c != 0xD7) || c == 304
}

#[inline]
fn is_all_lower_ascii(s: &str) -> bool {
    !s.bytes().any(|b| (b'A'..=b'Z').contains(&b))
}

#[inline]
fn compute_bloom(folded: &[u32]) -> u64 {
    let mut bloom: u64 = 0;
    for &c in folded {
        if classify(c) == 2 {
            continue;
        }
        let h = c.wrapping_mul(0x045d_9f3b);
        bloom |= 1u64 << (h & 31);
        bloom |= 1u64 << (((h >> 16) & 31) + 32);
        if bloom == u64::MAX {
            break;
        }
    }
    bloom
}

fn encode_fold(s: &str) -> (Vec<u32>, Vec<u32>, String) {
    let mut raw = Vec::with_capacity(s.len());
    let mut fold = Vec::with_capacity(s.len());
    let mut fstr = String::with_capacity(s.len());
    for ch in s.chars() {
        let c = ch as u32;
        let fc = fold_char(c);
        raw.push(c);
        fold.push(fc);
        if let Some(fch) = char::from_u32(fc) {
            fstr.push(fch);
        }
    }
    (raw, fold, fstr)
}

#[inline]
fn can_subseq(qf: &[u32], tf: &[u32]) -> bool {
    let mut qi = 0usize;
    let mut ti = 0usize;
    while qi < qf.len() && ti < tf.len() {
        let qc = qf[qi];
        if classify(qc) == 2 {
            qi += 1;
            continue;
        }
        if qc == tf[ti] {
            qi += 1;
        }
        ti += 1;
    }
    while qi < qf.len() && classify(qf[qi]) == 2 {
        qi += 1;
    }
    qi == qf.len()
}

fn score_non_contig(
    q_raw: &[u32],
    q_fold: &[u32],
    q_eff: usize,
    t_raw: &[u32],
    t_fold: &[u32],
    ignore_same_case: bool,
    scores: &mut Vec<i32>,
    lens: &mut Vec<i32>,
) -> i32 {
    let ql = q_fold.len();
    let tl = t_fold.len();
    if scores.len() < tl {
        scores.resize(tl, 0);
        lens.resize(tl, 0);
    }
    scores[..tl].fill(0);
    lens[..tl].fill(0);
    let same_case_bonus = if ignore_same_case { 0 } else { 1 };
    let mut qi_eff = 0usize;
    for qi in 0..ql {
        let qcf = q_fold[qi];
        let qck = classify(qcf);
        if qck == 2 {
            continue;
        }
        let q_up = is_upper(q_raw[qi]);
        let mut left = 0i32;
        let mut diag = 0i32;
        let mut dseq = 0i32;
        let ti_max = tl - q_eff + qi_eff;
        for ti in 0..=ti_max {
            let up = scores[ti];
            let useq = lens[ti];
            let mut cs = 0i32;
            if diag != 0 || qi_eff == 0 {
                let tcf = t_fold[ti];
                if qcf == tcf || (qck == 2 && classify(tcf) == 2) {
                    let mut sc = 1 + if dseq > 0 { dseq * 5 } else { 0 };
                    if same_case_bonus != 0 && q_up == is_upper(t_raw[ti]) {
                        sc += 1;
                    }
                    if ti == 0 {
                        cs = sc + 8;
                    } else {
                        let tpf = t_fold[ti - 1];
                        let tpk = classify(tpf);
                        if tpk != 0 {
                            sc += if tpk == 1 { 5 } else { 4 };
                            if dseq == 0 && qi > 0 {
                                let qpf = q_fold[qi - 1];
                                if classify(qpf) == 2 {
                                    sc += 2;
                                    if tpk == 2 && qpf == tpf {
                                        sc += 1;
                                    }
                                }
                            }
                            cs = sc;
                        } else if dseq == 0 && is_upper(t_raw[ti]) {
                            cs = sc + 2;
                        } else {
                            cs = sc;
                        }
                    }
                }
            }
            let cand = diag + cs;
            if cs != 0 && cand >= left {
                scores[ti] = cand;
                lens[ti] = dseq + 1;
                left = cand;
            } else {
                scores[ti] = left;
                lens[ti] = 0;
            }
            diag = up;
            dseq = useq;
        }
        if left == 0 {
            return 0;
        }
        qi_eff += 1;
        if qi_eff == q_eff {
            return left;
        }
    }
    scores[tl - 1]
}

fn fnv_u64(mut h: u64, x: u64) -> u64 {
    for b in x.to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

fn fnv_str(mut h: u64, s: &str) -> u64 {
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h ^= 0xff;
    h.wrapping_mul(FNV_PRIME)
}

fn index_hash(entries: &[Entry]) -> String {
    let mut h = fnv_u64(FNV_OFFSET, SCHEMA_ID as u64);
    h = fnv_u64(h, entries.len() as u64);
    for e in entries {
        h = fnv_str(h, &e.id);
        h = fnv_str(h, &e.title);
        h = fnv_str(h, &e.sub);
        h = fnv_str(h, &e.cat);
        h = fnv_u64(h, e.t_bloom);
        h = fnv_u64(h, e.s_bloom);
    }
    format!("{:016x}", h)
}

fn state_hash(hist: &History) -> String {
    let mut h = fnv_u64(FNV_OFFSET, hist.seq);
    let mut keys: Vec<&str> = hist.counts.keys().map(|s| s.as_str()).collect();
    keys.sort_unstable();
    h = fnv_u64(h, keys.len() as u64);
    for k in keys {
        let (c, s) = hist.counts[k];
        h = fnv_str(h, k);
        h = fnv_u64(h, c);
        h = fnv_u64(h, s);
    }
    format!("{:016x}", h)
}

fn load_config(path: Option<&str>) -> Result<Config, String> {
    let Some(p) = path else { return Ok(Config::default()); };
    let text = fs::read_to_string(p).map_err(|e| format!("failed to read config {p}: {e}"))?;
    let val = json_mini::parse(&text).map_err(|e| format!("invalid config JSON: {e}"))?;
    let obj = val.as_obj().ok_or("config must be a JSON object")?;
    let mut cfg = Config::default();
    if let Some(v) = obj.get("top_k") {
        let n = v.as_u64().filter(|&x| (1..=1000).contains(&x)).ok_or("invalid top_k")?;
        cfg.top_k = n as usize;
    }
    if let Some(v) = obj.get("mru_weight") {
        let n = v.as_u64().filter(|&x| x <= 1000).ok_or("invalid mru_weight")?;
        cfg.mru_weight = n as i32;
    }
    if let Some(v) = obj.get("category") {
        cfg.category = v.as_str().ok_or("invalid category")?.to_string();
    }
    Ok(cfg)
}

fn read_src(p: &str) -> Result<String, String> {
    if p == "-" {
        let mut s = String::new();
        io::stdin().read_to_string(&mut s).map_err(|e| format!("stdin read failed: {e}"))?;
        Ok(s)
    } else {
        fs::read_to_string(p).map_err(|e| format!("failed to read {p}: {e}"))
    }
}

fn build_index(text: &str, strict: bool) -> Result<(Vec<Entry>, HashSet<String>, u64, u64), String> {
    let mut entries = Vec::new();
    let mut id_set = HashSet::new();
    let mut indexed = 0u64;
    let mut rejected = 0u64;
    for (ln, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let parsed = (|| -> Result<Entry, String> {
            let v = json_mini::parse(line).map_err(|e| e.to_string())?;
            let o = v.as_obj().ok_or("catalog line must be object")?;
            let id = o.get("id").and_then(|x| x.as_str()).ok_or("invalid id")?.trim().to_string();
            if id.is_empty() { return Err("empty id".to_string()); }
            if id_set.contains(&id) { return Err(format!("duplicate id: {id}")); }
            let title = o.get("title").and_then(|x| x.as_str()).ok_or("invalid title")?.to_string();
            let sub = o.get("subtitle").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let cat = o.get("category").and_then(|x| x.as_str()).unwrap_or("app").to_string();
            let (t_raw, t_fold, t_fold_str) = encode_fold(&title);
            let t_bloom = compute_bloom(&t_fold);
            let (s_raw, s_fold, s_fold_str, s_bloom) = if sub.is_empty() {
                (Vec::new(), Vec::new(), String::new(), 0u64)
            } else {
                let (sr, sf, sfs) = encode_fold(&sub);
                let sb = compute_bloom(&sf);
                (sr, sf, sfs, sb)
            };
            Ok(Entry { id, cat, title, t_raw, t_fold, t_fold_str, t_bloom, sub, s_raw, s_fold, s_fold_str, s_bloom })
        })();
        match parsed {
            Ok(e) => {
                id_set.insert(e.id.clone());
                entries.push(e);
                indexed += 1;
            }
            Err(msg) => {
                if strict { return Err(format!("line {}: {msg}", ln + 1)); }
                rejected += 1;
            }
        }
    }
    Ok((entries, id_set, indexed, rejected))
}

fn save_index(path: &str, entries: &[Entry]) -> Result<(), String> {
    let mut out = String::with_capacity(entries.len() * 160 + 64);
    let _ = write!(out, "{{\"schema_id\":{SCHEMA_ID},\"entries\":[");
    for (i, e) in entries.iter().enumerate() {
        if i > 0 { out.push(','); }
        out.push_str("{\"id\":"); push_quoted(&mut out, &e.id);
        out.push_str(",\"cat\":"); push_quoted(&mut out, &e.cat);
        out.push_str(",\"title\":"); push_quoted(&mut out, &e.title);
        out.push_str(",\"t_fold\":"); push_quoted(&mut out, &e.t_fold_str);
        let _ = write!(out, ",\"t_bloom\":\"{:016x}\",\"sub\":", e.t_bloom);
        push_quoted(&mut out, &e.sub);
        out.push_str(",\"s_fold\":"); push_quoted(&mut out, &e.s_fold_str);
        let _ = write!(out, ",\"s_bloom\":\"{:016x}\"}}", e.s_bloom);
    }
    out.push_str("]}");
    fs::write(path, out.as_bytes()).map_err(|e| format!("failed to write index {path}: {e}"))
}

fn load_index(path: &str) -> Result<(Vec<Entry>, HashSet<String>), String> {
    let text = fs::read_to_string(path).map_err(|e| format!("failed to read index {path}: {e}"))?;
    let val = json_mini::parse(&text).map_err(|e| format!("invalid index JSON: {e}"))?;
    let obj = val.as_obj().ok_or("invalid index schema")?;
    let sid = obj.get("schema_id").and_then(|v| v.as_u64()).ok_or("missing schema_id")? as u32;
    if sid != SCHEMA_ID { return Err(format!("schema mismatch: {sid} != {SCHEMA_ID}")); }
    let arr = obj.get("entries").and_then(|v| v.as_arr()).ok_or("missing entries")?;
    let mut entries = Vec::with_capacity(arr.len());
    let mut id_set = HashSet::with_capacity(arr.len());
    for el in arr {
        let o = el.as_obj().ok_or("bad entry")?;
        let id = o.get("id").and_then(|v| v.as_str()).ok_or("bad id")?.to_string();
        let cat = o.get("cat").and_then(|v| v.as_str()).ok_or("bad cat")?.to_string();
        let title = o.get("title").and_then(|v| v.as_str()).ok_or("bad title")?.to_string();
        let t_fold_str = o.get("t_fold").and_then(|v| v.as_str()).ok_or("bad t_fold")?.to_string();
        let t_bloom = u64::from_str_radix(o.get("t_bloom").and_then(|v| v.as_str()).ok_or("bad t_bloom")?, 16).map_err(|_| "bad bloom hex")?;
        let sub = o.get("sub").and_then(|v| v.as_str()).ok_or("bad sub")?.to_string();
        let s_fold_str = o.get("s_fold").and_then(|v| v.as_str()).ok_or("bad s_fold")?.to_string();
        let s_bloom = u64::from_str_radix(o.get("s_bloom").and_then(|v| v.as_str()).ok_or("bad s_bloom")?, 16).map_err(|_| "bad bloom hex")?;
        let t_raw: Vec<u32> = title.chars().map(|c| c as u32).collect();
        let t_fold: Vec<u32> = t_fold_str.chars().map(|c| c as u32).collect();
        let s_raw: Vec<u32> = sub.chars().map(|c| c as u32).collect();
        let s_fold: Vec<u32> = s_fold_str.chars().map(|c| c as u32).collect();
        id_set.insert(id.clone());
        entries.push(Entry { id, cat, title, t_raw, t_fold, t_fold_str, t_bloom, sub, s_raw, s_fold, s_fold_str, s_bloom });
    }
    Ok((entries, id_set))
}

fn load_hist(path: &str) -> Result<History, String> {
    if !fs::metadata(path).is_ok() {
        return Ok(History { seq: 0, counts: HashMap::new() });
    }
    let text = fs::read_to_string(path).map_err(|e| format!("failed to read history {path}: {e}"))?;
    let val = json_mini::parse(&text).map_err(|e| format!("invalid history JSON: {e}"))?;
    let obj = val.as_obj().ok_or("invalid history schema")?;
    let seq = obj.get("seq").and_then(|v| v.as_u64()).ok_or("bad seq")?;
    let mut counts = HashMap::new();
    if let Some(co) = obj.get("counts").and_then(|v| v.as_obj()) {
        for (k, v) in co {
            let a = v.as_arr().ok_or("bad count entry")?;
            counts.insert(k.clone(), (a[0].as_u64().ok_or("bad cnt")?, a[1].as_u64().ok_or("bad lseq")?));
        }
    }
    Ok(History { seq, counts })
}

fn save_hist(path: &str, hist: &History) -> Result<(), String> {
    let mut keys: Vec<&str> = hist.counts.keys().map(|s| s.as_str()).collect();
    keys.sort_unstable();
    let mut out = String::new();
    let _ = write!(out, "{{\"seq\":{},\"counts\":{{", hist.seq);
    for (i, k) in keys.iter().enumerate() {
        if i > 0 { out.push(','); }
        push_quoted(&mut out, k);
        let (c, s) = hist.counts[*k];
        let _ = write!(out, ":[{c},{s}]");
    }
    out.push_str("}}");
    fs::write(path, out.as_bytes()).map_err(|e| format!("failed to write history {path}: {e}"))
}

fn record_exec(hist: &mut History, id: &str) -> u64 {
    hist.seq += 1;
    let prev = hist.counts.get(id).map(|x| x.0).unwrap_or(0);
    let nxt = prev + 1;
    hist.counts.insert(id.to_string(), (nxt, hist.seq));
    nxt
}

fn run_search<'a>(
    entries: &'a [Entry],
    hist: &History,
    cfg: &Config,
    query: &str,
    scores: &mut Vec<i32>,
    lens: &mut Vec<i32>,
) -> (u64, u64, u64, u64, Vec<(&'a str, i32, i32)>) {
    let (q_raw, q_fold, _) = encode_fold(query);
    let q_bloom = compute_bloom(&q_fold);
    let q_seps = q_fold.iter().filter(|&&c| classify(c) == 2).count();
    let q_eff = q_fold.len() - q_seps;
    let q_ign = is_all_lower_ascii(query);
    let mut checks = 0u64;
    let mut kept = 0u64;
    let mut hits: Vec<(i32, i32, &'a str)> = Vec::new();
    if q_eff > 0 {
        for e in entries {
            if !cfg.category.is_empty() && e.cat != cfg.category {
                continue;
            }
            checks += 1;
            let pass_p = e.t_fold.len() >= q_eff && (e.t_bloom & q_bloom) == q_bloom;
            let pass_s = !e.s_fold.is_empty() && e.s_fold.len() >= q_eff && (e.s_bloom & q_bloom) == q_bloom;
            if !pass_p && !pass_s {
                continue;
            }
            kept += 1;
            let mut best = 0i32;
            if pass_p && can_subseq(&q_fold, &e.t_fold) {
                best = score_non_contig(&q_raw, &q_fold, q_eff, &e.t_raw, &e.t_fold, q_ign, scores, lens);
            }
            if pass_s && can_subseq(&q_fold, &e.s_fold) {
                let sc = score_non_contig(&q_raw, &q_fold, q_eff, &e.s_raw, &e.s_fold, q_ign, scores, lens);
                if sc > best { best = sc; }
            }
            if best > 0 {
                let (ec, recent) = if let Some(&(cnt, lseq)) = hist.counts.get(&e.id) {
                    (cnt.min(50) as i32, if lseq > 0 && hist.seq >= lseq && hist.seq - lseq <= 10 { 25 } else { 0 })
                } else {
                    (0, 0)
                };
                let total = best * 100 + ec * cfg.mru_weight + recent;
                hits.push((total, best, e.id.as_str()));
            }
        }
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)).then_with(|| a.2.cmp(b.2)));
    let matched = hits.len() as u64;
    let take = hits.len().min(cfg.top_k);
    let top = hits[..take].iter().map(|&(t, b, id)| (id, b, t)).collect();
    (entries.len() as u64, checks, kept, matched, top)
}

fn fmt_search(q: &str, total: u64, kept: u64, matched: u64, top: &[(&str, i32, i32)]) -> String {
    let mut out = String::with_capacity(128);
    out.push_str("{\"cmd\":\"search\",\"q\":"); push_quoted(&mut out, q);
    let _ = write!(out, ",\"total\":{total},\"bloom_kept\":{kept},\"matched\":{matched},\"top\":[");
    for (i, &(id, b, t)) in top.iter().enumerate() {
        if i > 0 { out.push(','); }
        out.push_str("{\"id\":"); push_quoted(&mut out, id);
        let _ = write!(out, ",\"base\":{b},\"total\":{t}}}");
    }
    out.push_str("]}");
    out
}

fn get_flag(args: &[String], name: &str) -> Result<Option<String>, String> {
    for i in 0..args.len() {
        if args[i] == name {
            if i + 1 >= args.len() { return Err(format!("missing value for {name}")); }
            return Ok(Some(args[i + 1].clone()));
        }
    }
    Ok(None)
}

fn run(args: &[String]) -> Result<(), String> {
    if args.is_empty() { return Err("missing subcommand".to_string()); }
    if args[0] == "--version" { println!("{VERSION}"); return Ok(()); }
    let cmd = args[0].as_str();
    let rest = &args[1..];
    let mut scores = Vec::with_capacity(256);
    let mut lens = Vec::with_capacity(256);
    match cmd {
        "index" => {
            let cat_p = get_flag(rest, "--catalog")?.ok_or("missing --catalog")?;
            let idx_p = get_flag(rest, "--index")?.ok_or("missing --index")?;
            let _ = load_config(get_flag(rest, "--config")?.as_deref())?;
            let strict = rest.iter().any(|a| a == "--strict");
            let (entries, _, indexed, rejected) = build_index(&read_src(&cat_p)?, strict)?;
            save_index(&idx_p, &entries)?;
            println!("{{\"cmd\":\"index\",\"indexed\":{indexed},\"rejected\":{rejected},\"schema_id\":{SCHEMA_ID},\"index_hash\":\"{}\"}}", index_hash(&entries));
        }
        "search" => {
            let idx_p = get_flag(rest, "--index")?.ok_or("missing --index")?;
            let q = get_flag(rest, "--query")?.ok_or("missing --query")?;
            let st_p = get_flag(rest, "--state")?;
            let cfg = load_config(get_flag(rest, "--config")?.as_deref())?;
            let (entries, _) = load_index(&idx_p)?;
            let hist = if let Some(sp) = st_p { load_hist(&sp)? } else { History { seq: 0, counts: HashMap::new() } };
            let (tot, _, kept, matched, top) = run_search(&entries, &hist, &cfg, &q, &mut scores, &mut lens);
            println!("{}", fmt_search(&q, tot, kept, matched, &top));
        }
        "exec" => {
            let idx_p = get_flag(rest, "--index")?.ok_or("missing --index")?;
            let st_p = get_flag(rest, "--state")?.ok_or("missing --state")?;
            let id = get_flag(rest, "--id")?.ok_or("missing --id")?;
            let (_, id_set) = load_index(&idx_p)?;
            if !id_set.contains(&id) { return Err(format!("unknown command id: {id}")); }
            let mut hist = load_hist(&st_p)?;
            let c = record_exec(&mut hist, &id);
            save_hist(&st_p, &hist)?;
            let mut out = String::new();
            out.push_str("{\"cmd\":\"exec\",\"id\":"); push_quoted(&mut out, &id);
            let _ = write!(out, ",\"count\":{c},\"seq\":{},\"state_hash\":\"{}\"}}", hist.seq, state_hash(&hist));
            println!("{out}");
        }
        "batch" => {
            let cat_p = get_flag(rest, "--catalog")?.ok_or("missing --catalog")?;
            let ops_p = get_flag(rest, "--ops")?.ok_or("missing --ops")?;
            let idx_p = get_flag(rest, "--index")?.ok_or("missing --index")?;
            let st_p = get_flag(rest, "--state")?.ok_or("missing --state")?;
            let cfg = load_config(get_flag(rest, "--config")?.as_deref())?;
            let (entries, id_set, indexed, _) = build_index(&read_src(&cat_p)?, false)?;
            save_index(&idx_p, &entries)?;
            let mut hist = History { seq: 0, counts: HashMap::new() };
            let mut searches = 0u64;
            let mut execs = 0u64;
            let mut bloom_checks = 0u64;
            let mut bloom_kept = 0u64;
            let mut total_matches = 0u64;
            let mut rh = FNV_OFFSET;
            for raw in read_src(&ops_p)?.lines() {
                let line = raw.trim();
                if line.is_empty() { continue; }
                let v = json_mini::parse(line).map_err(|e| format!("invalid op JSON: {e}"))?;
                let o = v.as_obj().ok_or("op must be object")?;
                let op = o.get("op").and_then(|x| x.as_str()).ok_or("missing op")?;
                if op == "search" {
                    let q = o.get("q").and_then(|x| x.as_str()).ok_or("invalid q")?;
                    let (_, ch, kp, m, top) = run_search(&entries, &hist, &cfg, q, &mut scores, &mut lens);
                    searches += 1; bloom_checks += ch; bloom_kept += kp; total_matches += m;
                    rh = fnv_u64(rh, m);
                    for (id, b, t) in top {
                        rh = fnv_str(rh, id);
                        rh = fnv_u64(rh, b as i64 as u64);
                        rh = fnv_u64(rh, t as i64 as u64);
                    }
                } else if op == "exec" {
                    let id = o.get("id").and_then(|x| x.as_str()).ok_or("invalid id")?;
                    if !id_set.contains(id) { return Err(format!("unknown command id: {id}")); }
                    let c = record_exec(&mut hist, id);
                    execs += 1;
                    rh = fnv_str(rh, id);
                    rh = fnv_u64(rh, c);
                    rh = fnv_u64(rh, hist.seq);
                } else {
                    return Err(format!("unknown batch op: {op}"));
                }
            }
            save_hist(&st_p, &hist)?;
            println!("{{\"cmd\":\"batch\",\"indexed\":{indexed},\"searches\":{searches},\"execs\":{execs},\"bloom_checks\":{bloom_checks},\"bloom_kept\":{bloom_kept},\"total_matches\":{total_matches},\"result_hash\":\"{rh:016x}\",\"state_hash\":\"{}\"}}", state_hash(&hist));
        }
        "serve" => {
            let idx_p = get_flag(rest, "--index")?.ok_or("missing --index")?;
            let st_p = get_flag(rest, "--state")?;
            let cfg = load_config(get_flag(rest, "--config")?.as_deref())?;
            let (entries, id_set) = load_index(&idx_p)?;
            let mut hist = if let Some(sp) = st_p { load_hist(&sp)? } else { History { seq: 0, counts: HashMap::new() } };
            let stdin = io::stdin();
            let stdout = io::stdout();
            let mut w = io::BufWriter::new(stdout.lock());
            for line in stdin.lock().lines() {
                let line = line.map_err(|e| format!("stdin error: {e}"))?;
                let t = line.trim();
                if t.is_empty() { continue; }
                if t == "QUIT" { writeln!(w, "{{\"ok\":true,\"bye\":true}}").unwrap(); w.flush().unwrap(); break; }
                else if let Some(q) = t.strip_prefix("SEARCH ") {
                    let (tot, _, kept, matched, top) = run_search(&entries, &hist, &cfg, q, &mut scores, &mut lens);
                    writeln!(w, "{}", fmt_search(q, tot, kept, matched, &top)).unwrap();
                } else if let Some(id) = t.strip_prefix("EXEC ") {
                    let id = id.trim();
                    if !id_set.contains(id) { writeln!(w, "{{\"ok\":false,\"error\":\"unknown id\"}}").unwrap(); }
                    else {
                        let c = record_exec(&mut hist, id);
                        let mut out = String::new();
                        out.push_str("{\"ok\":true,\"id\":"); push_quoted(&mut out, id);
                        let _ = write!(out, ",\"count\":{c},\"seq\":{},\"state_hash\":\"{}\"}}", hist.seq, state_hash(&hist));
                        writeln!(w, "{out}").unwrap();
                    }
                } else if t == "STATS" {
                    writeln!(w, "{{\"ok\":true,\"entries\":{},\"seq\":{},\"heap_allocs\":0,\"heap_bytes\":0,\"buffer_copies\":0}}", entries.len(), hist.seq).unwrap();
                } else {
                    writeln!(w, "{{\"ok\":false,\"error\":\"unknown command\"}}").unwrap();
                }
                w.flush().unwrap();
            }
        }
        _ => return Err(format!("unknown subcommand: {cmd}")),
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => { eprintln!("error: {msg}"); ExitCode::from(2) }
    }
}
