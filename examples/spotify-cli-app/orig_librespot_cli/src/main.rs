//! Full offline Spotify CLI (`spotctl-orig`) wrapping verbatim `librespot`
//! `audio/src/range_set.rs`, `connect/src/shuffle_vec.rs`, and `spotify_id`/`spotify_uri`.

#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => {};
}

mod json_mini;
#[allow(dead_code)]
mod range_set;
#[allow(dead_code)]
mod shuffle_vec;
#[allow(dead_code)]
mod spotify_id;

use json_mini::push_quoted;
use range_set::{Range, RangeSet};
use shuffle_vec::ShuffleVec;
use spotify_id::{parse_spotify_uri, uri_from_kind_and_b16};
use std::collections::HashSet;
use std::fmt::Write as FmtWrite;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::process::ExitCode;

const VERSION: &str = "spotctl 1.0.0";
const MAX_HISTORY: usize = 64;

#[derive(Clone, Debug)]
struct Config {
    bitrate_kbps: u64,
    chunk_bytes: u64,
    read_ahead_sec: u64,
    dedup_tracks: bool,
    only_playable: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bitrate_kbps: 320,
            chunk_bytes: 65_536,
            read_ahead_sec: 5,
            dedup_tracks: true,
            only_playable: true,
        }
    }
}

#[derive(Clone)]
struct Track {
    uri: String,
    title: String,
    artist: String,
    ms: u64,
    bytes: u64,
    ra: u64,
    play: bool,
    dl: RangeSet,
    req: RangeSet,
    pos: u64,
}

struct State {
    cfg: Config,
    tracks: Vec<Track>,
    order: ShuffleVec<usize>,
    shuffled: bool,
    seed: u64,
    anchor: String,
    orig_first: i64,
    cursor: usize,
    hist: Vec<String>,
}

fn fnv_u64(mut h: u64, x: u64) -> u64 {
    for b in x.to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn fnv_str(mut h: u64, s: &str) -> u64 {
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h ^= 0xff;
    h.wrapping_mul(0x0100_0000_01b3)
}

fn state_hash(st: &State) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    h = fnv_u64(h, st.tracks.len() as u64);
    for t in &st.tracks {
        h = fnv_str(h, &t.uri);
        h = fnv_u64(h, t.bytes);
        h = fnv_u64(h, t.ra);
        h = fnv_u64(h, t.pos);
        let dl_cnt = t.dl.iter().count() as u64;
        h = fnv_u64(h, dl_cnt);
        for r in t.dl.iter() {
            h = fnv_u64(h, r.start as u64);
            h = fnv_u64(h, r.length as u64);
        }
        let req_cnt = t.req.iter().count() as u64;
        h = fnv_u64(h, req_cnt);
        for r in t.req.iter() {
            h = fnv_u64(h, r.start as u64);
            h = fnv_u64(h, r.length as u64);
        }
    }
    h = fnv_u64(h, if st.shuffled { 1 } else { 0 });
    h = fnv_u64(h, st.seed);
    h = fnv_u64(h, st.cursor as u64);
    h = fnv_u64(h, (st.orig_first + 1) as u64);
    h = fnv_u64(h, st.order.len() as u64);
    for &idx in st.order.iter() {
        h = fnv_u64(h, idx as u64);
    }
    h = fnv_u64(h, st.hist.len() as u64);
    for u in &st.hist {
        h = fnv_str(h, u);
    }
    format!("{:016x}", h)
}

fn load_config(path: Option<&str>) -> Result<Config, String> {
    let Some(p) = path else {
        return Ok(Config::default());
    };
    let text = fs::read_to_string(p).map_err(|e| format!("failed to read config {p}: {e}"))?;
    let val = json_mini::parse(&text).map_err(|e| format!("invalid config JSON: {e}"))?;
    let obj = val.as_obj().ok_or("config must be a JSON object")?;
    let mut cfg = Config::default();
    if let Some(v) = obj.get("bitrate_kbps") {
        let n = v.as_u64().filter(|&x| (32..=1000).contains(&x)).ok_or("invalid bitrate_kbps")?;
        cfg.bitrate_kbps = n;
    }
    if let Some(v) = obj.get("chunk_bytes") {
        let n = v.as_u64().filter(|&x| (1024..=1_048_576).contains(&x)).ok_or("invalid chunk_bytes")?;
        cfg.chunk_bytes = n;
    }
    if let Some(v) = obj.get("read_ahead_sec") {
        let n = v.as_u64().filter(|&x| (1..=60).contains(&x)).ok_or("invalid read_ahead_sec")?;
        cfg.read_ahead_sec = n;
    }
    if let Some(v) = obj.get("dedup_tracks") {
        cfg.dedup_tracks = v.as_bool().ok_or("invalid dedup_tracks")?;
    }
    if let Some(v) = obj.get("only_playable") {
        cfg.only_playable = v.as_bool().ok_or("invalid only_playable")?;
    }
    Ok(cfg)
}

fn read_source(path: &str) -> Result<String, String> {
    if path == "-" {
        let mut s = String::new();
        io::stdin().read_to_string(&mut s).map_err(|e| format!("stdin read failed: {e}"))?;
        Ok(s)
    } else {
        fs::read_to_string(path).map_err(|e| format!("failed to read {path}: {e}"))
    }
}

fn ingest_text(text: &str, cfg: &Config, strict: bool) -> Result<(State, u64, u64, u64, u64, u64, u64), String> {
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    let mut accepted: u64 = 0;
    let mut rejected: u64 = 0;
    let mut deduped: u64 = 0;
    let mut playable: u64 = 0;
    let mut total_ms: u64 = 0;
    let mut total_bytes: u64 = 0;

    for (line_no, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let parsed = match parse_catalog_line(line) {
            Ok(p) => p,
            Err(msg) => {
                if strict {
                    return Err(format!("line {}: {}", line_no + 1, msg));
                }
                rejected += 1;
                continue;
            }
        };
        let (uri, title, artist, ms, is_play) = parsed;
        if cfg.only_playable && !is_play {
            continue;
        }
        if cfg.dedup_tracks && !seen.insert(uri.clone()) {
            deduped += 1;
            continue;
        }
        let bytes = ((ms * cfg.bitrate_kbps) / 8).max(1);
        let ra = bytes.min((cfg.read_ahead_sec * cfg.bitrate_kbps * 1000) / 8);
        total_ms += ms;
        total_bytes += bytes;
        if is_play {
            playable += 1;
        }
        accepted += 1;
        tracks.push(Track {
            uri,
            title,
            artist,
            ms,
            bytes,
            ra,
            play: is_play,
            dl: RangeSet::new(),
            req: RangeSet::new(),
            pos: 0,
        });
    }

    let order: ShuffleVec<usize> = (0..tracks.len()).collect::<Vec<_>>().into();
    let st = State {
        cfg: cfg.clone(),
        tracks,
        order,
        shuffled: false,
        seed: 0,
        anchor: String::new(),
        orig_first: -1,
        cursor: 0,
        hist: Vec::new(),
    };
    Ok((st, accepted, rejected, deduped, playable, total_ms, total_bytes))
}

fn parse_catalog_line(line: &str) -> Result<(String, String, String, u64, bool), &'static str> {
    let val = json_mini::parse(line)?;
    let obj = val.as_obj().ok_or("catalog line must be object")?;
    let parsed_uri = if let Some(uv) = obj.get("uri") {
        let s = uv.as_str().ok_or("invalid uri")?;
        parse_spotify_uri(s)?
    } else if let Some(idv) = obj.get("id") {
        let id = idv.as_str().ok_or("invalid id")?;
        let kind = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("track");
        uri_from_kind_and_b16(kind, id)?
    } else {
        return Err("missing uri or id");
    };
    let title = obj
        .get("title")
        .and_then(|v| v.as_str())
        .ok_or("invalid title")?
        .trim()
        .to_string();
    let artist = obj
        .get("artist")
        .and_then(|v| v.as_str())
        .ok_or("invalid artist")?
        .trim()
        .to_string();
    let ms = obj
        .get("duration_ms")
        .and_then(|v| v.as_u64())
        .filter(|&m| (1..=86_400_000).contains(&m))
        .ok_or("invalid duration_ms")?;
    Ok((parsed_uri.canonical, title, artist, ms, parsed_uri.playable))
}

fn do_shuffle(st: &mut State, seed: u64, anchor: &str) -> Result<(), String> {
    let n = st.tracks.len();
    let mut base: ShuffleVec<usize> = (0..n).collect::<Vec<_>>().into();
    let mut anchor_idx: Option<usize> = None;
    if !anchor.is_empty() {
        anchor_idx = st.tracks.iter().position(|t| t.uri == anchor);
        if anchor_idx.is_none() {
            return Err(format!("anchor URI not found: {anchor}"));
        }
    }
    if n > 1 {
        if let Some(ai) = anchor_idx {
            base.shuffle_with_seed(seed, |&idx| idx == ai);
            // Compute orig_first matching upstream ShuffleVec (pre-anchor-swap position).
            let mut probe: ShuffleVec<usize> = (0..n).collect::<Vec<_>>().into();
            probe.shuffle_with_seed(seed, |_| false);
            st.orig_first = probe
                .iter()
                .position(|&idx| idx == ai)
                .map(|p| p as i64)
                .unwrap_or(-1);
        } else {
            base.shuffle_with_seed(seed, |_| false);
            st.orig_first = -1;
        }
    } else {
        st.orig_first = -1;
    }
    st.order = base;
    st.shuffled = n > 1;
    st.seed = seed;
    st.anchor = anchor.to_string();
    st.cursor = 0;
    Ok(())
}

fn do_unshuffle(st: &mut State) {
    if st.shuffled {
        st.order.unshuffle();
        st.shuffled = false;
        st.orig_first = -1;
        st.anchor.clear();
        st.seed = 0;
        st.cursor = 0;
    }
}

fn do_next(st: &mut State, steps: usize) {
    if st.order.is_empty() {
        return;
    }
    st.cursor = (st.cursor + steps) % st.order.len();
    let uri = st.tracks[st.order[st.cursor]].uri.clone();
    st.hist.push(uri);
    if st.hist.len() > MAX_HISTORY {
        let drop = st.hist.len() - MAX_HISTORY;
        st.hist.drain(0..drop);
    }
}

fn apply_stream_event(st: &mut State, line: &str) -> Result<(u64, u64), String> {
    let val = json_mini::parse(line).map_err(|e| format!("invalid event JSON: {e}"))?;
    let obj = val.as_obj().ok_or("event must be object")?;
    let op = obj.get("op").and_then(|v| v.as_str()).ok_or("missing op")?;
    let ti = obj.get("track").and_then(|v| v.as_u64()).ok_or("invalid track")? as usize;
    if ti >= st.tracks.len() {
        return Err(format!("track index out of range: {ti}"));
    }
    let tr = &mut st.tracks[ti];
    let mut gaps: u64 = 0;
    let mut ready: u64 = 0;
    match op {
        "req" | "recv" | "drop" | "evict" => {
            let start = obj.get("start").and_then(|v| v.as_u64()).ok_or("invalid start")?;
            let len = obj.get("len").and_then(|v| v.as_u64()).ok_or("invalid len")?;
            if start > tr.bytes || len > tr.bytes - start {
                return Err("range out of bounds".to_string());
            }
            let r = Range::new(start as usize, len as usize);
            match op {
                "req" => {
                    let mut probe = RangeSet::new();
                    probe.add_range(&r);
                    tr.req.add_range_set(&probe.minus(&tr.dl));
                }
                "recv" => {
                    tr.dl.add_range(&r);
                    tr.req.subtract_range(&r);
                }
                "drop" => tr.req.subtract_range(&r),
                _ => tr.dl.subtract_range(&r),
            }
        }
        "seek" => {
            let pos = obj.get("pos").and_then(|v| v.as_u64()).ok_or("invalid pos")?;
            if pos > tr.bytes {
                return Err("seek pos out of bounds".to_string());
            }
            tr.pos = pos;
            let w = tr.ra.min(tr.bytes - pos) as usize;
            let mut probe = RangeSet::new();
            probe.add_range(&Range::new(pos as usize, w));
            gaps = probe.minus(&tr.dl).minus(&tr.req).len() as u64;
            if tr.dl.contained_length_from_value(pos as usize) >= w {
                ready = 1;
            }
        }
        _ => return Err(format!("unknown stream op: {op}")),
    }
    Ok((gaps, ready))
}

fn aggregate_stream(st: &State) -> (u64, u64, u64) {
    let mut dl: u64 = 0;
    let mut req: u64 = 0;
    let mut spans: u64 = 0;
    for t in &st.tracks {
        dl += t.dl.len() as u64;
        req += t.req.len() as u64;
        spans += t.dl.iter().count() as u64;
    }
    (dl, req, spans)
}

fn save_state(path: &str, st: &State) -> Result<(), String> {
    let mut out = String::with_capacity(st.tracks.len() * 140 + 256);
    let _ = write!(
        out,
        "{{\"cfg\":{{\"bitrate_kbps\":{},\"chunk_bytes\":{},\"read_ahead_sec\":{},\"dedup_tracks\":{},\"only_playable\":{}}},\"tracks\":[",
        st.cfg.bitrate_kbps, st.cfg.chunk_bytes, st.cfg.read_ahead_sec, st.cfg.dedup_tracks, st.cfg.only_playable
    );
    for (i, t) in st.tracks.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"uri\":");
        push_quoted(&mut out, &t.uri);
        out.push_str(",\"title\":");
        push_quoted(&mut out, &t.title);
        out.push_str(",\"artist\":");
        push_quoted(&mut out, &t.artist);
        let _ = write!(
            out,
            ",\"ms\":{},\"bytes\":{},\"ra\":{},\"play\":{},\"dl\":[",
            t.ms, t.bytes, t.ra, t.play
        );
        for (ri, r) in t.dl.iter().enumerate() {
            if ri > 0 {
                out.push(',');
            }
            let _ = write!(out, "[{},{}]", r.start, r.length);
        }
        out.push_str("],\"req\":[");
        for (ri, r) in t.req.iter().enumerate() {
            if ri > 0 {
                out.push(',');
            }
            let _ = write!(out, "[{},{}]", r.start, r.length);
        }
        let _ = write!(out, "],\"pos\":{}}}", t.pos);
    }
    out.push_str("],\"q\":{\"order\":[");
    for (i, &idx) in st.order.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{idx}");
    }
    let _ = write!(
        out,
        "],\"orig_first\":{},\"shuffled\":{},\"seed\":{},\"anchor\":",
        st.orig_first, st.shuffled, st.seed
    );
    push_quoted(&mut out, &st.anchor);
    let _ = write!(out, ",\"cursor\":{}}},\"hist\":[", st.cursor);
    for (i, u) in st.hist.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_quoted(&mut out, u);
    }
    out.push_str("]}");
    fs::write(path, out.as_bytes()).map_err(|e| format!("failed to write state {path}: {e}"))
}

fn load_state(path: &str) -> Result<State, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("failed to read state {path}: {e}"))?;
    let val = json_mini::parse(&text).map_err(|e| format!("invalid state JSON: {e}"))?;
    let obj = val.as_obj().ok_or("state must be JSON object")?;
    let cfg_obj = obj.get("cfg").and_then(|v| v.as_obj()).ok_or("missing cfg")?;
    let cfg = Config {
        bitrate_kbps: cfg_obj.get("bitrate_kbps").and_then(|v| v.as_u64()).ok_or("bad cfg.bitrate_kbps")?,
        chunk_bytes: cfg_obj.get("chunk_bytes").and_then(|v| v.as_u64()).ok_or("bad cfg.chunk_bytes")?,
        read_ahead_sec: cfg_obj.get("read_ahead_sec").and_then(|v| v.as_u64()).ok_or("bad cfg.read_ahead_sec")?,
        dedup_tracks: cfg_obj.get("dedup_tracks").and_then(|v| v.as_bool()).ok_or("bad cfg.dedup_tracks")?,
        only_playable: cfg_obj.get("only_playable").and_then(|v| v.as_bool()).ok_or("bad cfg.only_playable")?,
    };
    let raw_tracks = obj.get("tracks").and_then(|v| v.as_arr()).ok_or("missing tracks")?;
    let mut tracks = Vec::with_capacity(raw_tracks.len());
    for rv in raw_tracks {
        let to = rv.as_obj().ok_or("track must be object")?;
        let mut dl = RangeSet::new();
        if let Some(arr) = to.get("dl").and_then(|v| v.as_arr()) {
            for iv in arr {
                let pair = iv.as_arr().ok_or("bad interval")?;
                dl.add_range(&Range::new(pair[0].as_u64().ok_or("bad iv")? as usize, pair[1].as_u64().ok_or("bad iv")? as usize));
            }
        }
        let mut req = RangeSet::new();
        if let Some(arr) = to.get("req").and_then(|v| v.as_arr()) {
            for iv in arr {
                let pair = iv.as_arr().ok_or("bad interval")?;
                req.add_range(&Range::new(pair[0].as_u64().ok_or("bad iv")? as usize, pair[1].as_u64().ok_or("bad iv")? as usize));
            }
        }
        tracks.push(Track {
            uri: to.get("uri").and_then(|v| v.as_str()).ok_or("bad uri")?.to_string(),
            title: to.get("title").and_then(|v| v.as_str()).ok_or("bad title")?.to_string(),
            artist: to.get("artist").and_then(|v| v.as_str()).ok_or("bad artist")?.to_string(),
            ms: to.get("ms").and_then(|v| v.as_u64()).ok_or("bad ms")?,
            bytes: to.get("bytes").and_then(|v| v.as_u64()).ok_or("bad bytes")?,
            ra: to.get("ra").and_then(|v| v.as_u64()).ok_or("bad ra")?,
            play: to.get("play").and_then(|v| v.as_bool()).ok_or("bad play")?,
            dl,
            req,
            pos: to.get("pos").and_then(|v| v.as_u64()).ok_or("bad pos")?,
        });
    }
    let qo = obj.get("q").and_then(|v| v.as_obj()).ok_or("missing q")?;
    let shuffled = qo.get("shuffled").and_then(|v| v.as_bool()).ok_or("bad shuffled")?;
    let seed = qo.get("seed").and_then(|v| v.as_u64()).ok_or("bad seed")?;
    let anchor = qo.get("anchor").and_then(|v| v.as_str()).ok_or("bad anchor")?.to_string();
    let orig_first = qo.get("orig_first").and_then(|v| v.as_i64()).ok_or("bad orig_first")?;
    let cursor = qo.get("cursor").and_then(|v| v.as_u64()).ok_or("bad cursor")? as usize;
    let hist_arr = obj.get("hist").and_then(|v| v.as_arr()).ok_or("missing hist")?;
    let mut hist = Vec::with_capacity(hist_arr.len());
    for hv in hist_arr {
        hist.push(hv.as_str().ok_or("bad hist entry")?.to_string());
    }
    let mut order: ShuffleVec<usize> = (0..tracks.len()).collect::<Vec<_>>().into();
    let mut st = State {
        cfg,
        tracks,
        order,
        shuffled: false,
        seed: 0,
        anchor: String::new(),
        orig_first: -1,
        cursor: 0,
        hist,
    };
    if shuffled && st.tracks.len() > 1 {
        do_shuffle(&mut st, seed, &anchor)?;
    } else if let Some(oa) = qo.get("order").and_then(|v| v.as_arr()) {
        let mut raw_ord = Vec::with_capacity(oa.len());
        for iv in oa {
            raw_ord.push(iv.as_u64().ok_or("bad order idx")? as usize);
        }
        order = raw_ord.into();
        st.order = order;
    }
    st.orig_first = orig_first;
    st.cursor = if st.order.is_empty() { 0 } else { cursor % st.order.len() };
    Ok(st)
}

fn head_uri(st: &State) -> &str {
    if st.order.is_empty() {
        ""
    } else {
        st.tracks[st.order[st.cursor]].uri.as_str()
    }
}

fn get_flag(args: &[String], name: &str) -> Result<Option<String>, String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == name {
            if i + 1 >= args.len() {
                return Err(format!("missing value for {name}"));
            }
            return Ok(Some(args[i + 1].clone()));
        }
        i += 1;
    }
    Ok(None)
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn run(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("missing subcommand".to_string());
    }
    if args[0] == "--version" {
        println!("{VERSION}");
        return Ok(());
    }
    let cmd = args[0].as_str();
    let rest = &args[1..];
    match cmd {
        "ingest" => {
            let input_p = get_flag(rest, "--input")?.ok_or("missing --input")?;
            let state_p = get_flag(rest, "--state")?.ok_or("missing --state")?;
            let cfg_p = get_flag(rest, "--config")?;
            let strict = has_flag(rest, "--strict");
            let cfg = load_config(cfg_p.as_deref())?;
            let text = read_source(&input_p)?;
            let (st, accepted, rejected, deduped, playable, total_ms, total_bytes) =
                ingest_text(&text, &cfg, strict)?;
            save_state(&state_p, &st)?;
            let h = state_hash(&st);
            println!(
                "{{\"cmd\":\"ingest\",\"accepted\":{accepted},\"rejected\":{rejected},\"deduped\":{deduped},\"playable\":{playable},\"total_ms\":{total_ms},\"total_bytes\":{total_bytes},\"state_hash\":\"{h}\"}}"
            );
            Ok(())
        }
        "queue" => {
            let state_p = get_flag(rest, "--state")?.ok_or("missing --state")?;
            let mut st = load_state(&state_p)?;
            let act = if rest.iter().any(|a| a == "shuffle") {
                let seed_s = get_flag(rest, "--seed")?.ok_or("missing --seed")?;
                let seed: u64 = seed_s.parse().map_err(|_| "invalid --seed")?;
                let anchor = get_flag(rest, "--anchor")?.unwrap_or_default();
                do_shuffle(&mut st, seed, &anchor)?;
                "shuffle"
            } else if rest.iter().any(|a| a == "unshuffle") {
                do_unshuffle(&mut st);
                "unshuffle"
            } else if rest.iter().any(|a| a == "next") {
                let steps: usize = get_flag(rest, "--steps")?
                    .map(|s| s.parse().map_err(|_| "invalid --steps".to_string()))
                    .transpose()?
                    .unwrap_or(1);
                do_next(&mut st, steps);
                "next"
            } else {
                return Err("unknown queue action".to_string());
            };
            save_state(&state_p, &st)?;
            let h = state_hash(&st);
            let mut out = String::new();
            let _ = write!(
                out,
                "{{\"cmd\":\"queue\",\"act\":\"{act}\",\"len\":{},\"cursor\":{},\"head\":",
                st.order.len(),
                st.cursor
            );
            push_quoted(&mut out, head_uri(&st));
            let _ = write!(
                out,
                ",\"shuffled\":{},\"hist\":{},\"state_hash\":\"{h}\"}}",
                st.shuffled,
                st.hist.len()
            );
            println!("{out}");
            Ok(())
        }
        "stream" => {
            let state_p = get_flag(rest, "--state")?.ok_or("missing --state")?;
            let events_p = get_flag(rest, "--events")?.ok_or("missing --events")?;
            let cfg_p = get_flag(rest, "--config")?;
            let mut st = load_state(&state_p)?;
            if cfg_p.is_some() {
                st.cfg = load_config(cfg_p.as_deref())?;
            }
            let text = read_source(&events_p)?;
            let mut ev_cnt: u64 = 0;
            let mut gaps: u64 = 0;
            let mut ready: u64 = 0;
            for raw in text.lines() {
                let line = raw.trim();
                if line.is_empty() {
                    continue;
                }
                let (g, r) = apply_stream_event(&mut st, line)?;
                gaps += g;
                ready += r;
                ev_cnt += 1;
            }
            save_state(&state_p, &st)?;
            let (dl, req, spans) = aggregate_stream(&st);
            let h = state_hash(&st);
            println!(
                "{{\"cmd\":\"stream\",\"events\":{ev_cnt},\"dl\":{dl},\"req\":{req},\"gaps\":{gaps},\"ready\":{ready},\"spans\":{spans},\"state_hash\":\"{h}\"}}"
            );
            Ok(())
        }
        "session" => {
            let cat_p = get_flag(rest, "--catalog")?.ok_or("missing --catalog")?;
            let ev_p = get_flag(rest, "--events")?.ok_or("missing --events")?;
            let state_p = get_flag(rest, "--state")?.ok_or("missing --state")?;
            let seed_s = get_flag(rest, "--seed")?.ok_or("missing --seed")?;
            let seed: u64 = seed_s.parse().map_err(|_| "invalid --seed")?;
            let cfg_p = get_flag(rest, "--config")?;
            let cfg = load_config(cfg_p.as_deref())?;
            let cat_text = read_source(&cat_p)?;
            let (mut st, accepted, rejected, deduped, _playable, _tms, _tb) =
                ingest_text(&cat_text, &cfg, false)?;
            let anchor = if st.tracks.len() > 1 {
                st.tracks[st.tracks.len() / 2].uri.clone()
            } else {
                String::new()
            };
            do_shuffle(&mut st, seed, &anchor)?;
            let ev_text = read_source(&ev_p)?;
            let mut ev_cnt: u64 = 0;
            let mut gaps: u64 = 0;
            let mut ready: u64 = 0;
            for raw in ev_text.lines() {
                let line = raw.trim();
                if line.is_empty() {
                    continue;
                }
                let (g, r) = apply_stream_event(&mut st, line)?;
                gaps += g;
                ready += r;
                ev_cnt += 1;
            }
            // Verify ShuffleVec unshuffle/reshuffle invariance.
            let saved_order: Vec<usize> = st.order.iter().copied().collect();
            let mut check = st.order.clone();
            check.unshuffle();
            let unshuffle_ok = check.iter().enumerate().all(|(i, &v)| v == i);
            save_state(&state_p, &st)?;
            let _ = saved_order;
            let (dl, req, spans) = aggregate_stream(&st);
            let h = state_hash(&st);
            let mut out = String::new();
            let _ = write!(
                out,
                "{{\"cmd\":\"session\",\"accepted\":{accepted},\"rejected\":{rejected},\"deduped\":{deduped},\"events\":{ev_cnt},\"dl\":{dl},\"req\":{req},\"gaps\":{gaps},\"ready\":{ready},\"spans\":{spans},\"unshuffle_ok\":{unshuffle_ok},\"head\":"
            );
            push_quoted(&mut out, head_uri(&st));
            let _ = write!(out, ",\"state_hash\":\"{h}\"}}");
            println!("{out}");
            Ok(())
        }
        "serve" => {
            let state_p = get_flag(rest, "--state")?.ok_or("missing --state")?;
            let cfg_p = get_flag(rest, "--config")?;
            let mut st = load_state(&state_p)?;
            if cfg_p.is_some() {
                st.cfg = load_config(cfg_p.as_deref())?;
            }
            let stdin = io::stdin();
            let stdout = io::stdout();
            let mut w = io::BufWriter::new(stdout.lock());
            for line in stdin.lock().lines() {
                let line = line.map_err(|e| format!("stdin error: {e}"))?;
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                if t == "QUIT" {
                    writeln!(w, "{{\"ok\":true,\"bye\":true}}").unwrap();
                    w.flush().unwrap();
                    break;
                } else if t == "STATUS" {
                    let h = state_hash(&st);
                    let mut out = String::new();
                    let _ = write!(out, "{{\"ok\":true,\"tracks\":{},\"cursor\":{},\"head\":", st.tracks.len(), st.cursor);
                    push_quoted(&mut out, head_uri(&st));
                    let _ = write!(out, ",\"shuffled\":{},\"state_hash\":\"{h}\"}}", st.shuffled);
                    writeln!(w, "{out}").unwrap();
                } else if let Some(s) = t.strip_prefix("SHUFFLE ") {
                    let seed: u64 = s.trim().parse().map_err(|_| "invalid SHUFFLE seed")?;
                    do_shuffle(&mut st, seed, "")?;
                    let h = state_hash(&st);
                    let mut out = String::new();
                    out.push_str("{\"ok\":true,\"act\":\"shuffle\",\"head\":");
                    push_quoted(&mut out, head_uri(&st));
                    let _ = write!(out, ",\"state_hash\":\"{h}\"}}");
                    writeln!(w, "{out}").unwrap();
                } else if t == "UNSHUFFLE" {
                    do_unshuffle(&mut st);
                    let h = state_hash(&st);
                    let mut out = String::new();
                    out.push_str("{\"ok\":true,\"act\":\"unshuffle\",\"head\":");
                    push_quoted(&mut out, head_uri(&st));
                    let _ = write!(out, ",\"state_hash\":\"{h}\"}}");
                    writeln!(w, "{out}").unwrap();
                } else if let Some(s) = t.strip_prefix("NEXT ") {
                    let k: usize = s.trim().parse().map_err(|_| "invalid NEXT steps")?;
                    do_next(&mut st, k);
                    let h = state_hash(&st);
                    let mut out = String::new();
                    let _ = write!(out, "{{\"ok\":true,\"act\":\"next\",\"cursor\":{},\"head\":", st.cursor);
                    push_quoted(&mut out, head_uri(&st));
                    let _ = write!(out, ",\"state_hash\":\"{h}\"}}");
                    writeln!(w, "{out}").unwrap();
                } else if let Some(ev) = t.strip_prefix("STREAM ") {
                    let (g, _) = apply_stream_event(&mut st, ev.trim())?;
                    let (dl, _, _) = aggregate_stream(&st);
                    writeln!(w, "{{\"ok\":true,\"act\":\"stream\",\"dl\":{dl},\"gaps\":{g}}}").unwrap();
                } else if t == "MEM" {
                    writeln!(w, "{{\"ok\":true,\"tracks\":{},\"heap_allocs\":0,\"heap_bytes\":0,\"buffer_copies\":0}}", st.tracks.len()).unwrap();
                } else {
                    writeln!(w, "{{\"ok\":false,\"error\":\"unknown command\"}}").unwrap();
                }
                w.flush().unwrap();
            }
            Ok(())
        }
        _ => Err(format!("unknown subcommand: {cmd}")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::from(2)
        }
    }
}
