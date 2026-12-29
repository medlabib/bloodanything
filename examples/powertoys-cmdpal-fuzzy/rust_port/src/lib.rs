//! Rust port of Microsoft PowerToys CmdPal `FuzzyStringMatcher.cs` (MIT License)
//! @ commit 2497df127931d6b9a668f0107304669b0e257580 (`removeDiacritics = false`).

use serde_json::Value;
use std::fmt::Write;
use std::slice;

pub const MAX_LIMIT: usize = 1000;
const MAX_DP_AREA: usize = i32::MAX as usize;

#[derive(Clone, Debug)]
pub struct RankInput {
    pub query: String,
    pub contiguous: bool,
    pub limit: usize,
    pub items: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct RankEntry {
    pub i: u64,
    pub s: i64,
    pub p: Vec<u64>,
}

#[derive(Clone, Debug)]
pub struct RankResult {
    pub hits: u64,
    pub top: Vec<RankEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankError {
    pub message: &'static str,
}

#[inline]
pub fn fold_char(c: u32) -> u32 {
    if c == 92 {
        47
    } else if (97..=122).contains(&c) || ((0xE0..=0xFE).contains(&c) && c != 0xF7) {
        c - 32
    } else {
        c
    }
}

#[inline]
pub fn is_upper(c: u32) -> bool {
    (65..=90).contains(&c) || ((0xC0..=0xDE).contains(&c) && c != 0xD7) || c == 304
}

#[inline]
fn compute_char_score(q_raw: u32, has_prev: bool, t_prev: u32, t_curr: u32, seq_len: i32) -> i32 {
    let mut score = 1;
    if seq_len > 0 {
        score += seq_len * 5;
    }
    if q_raw == t_curr {
        score += 1;
    }
    if !has_prev {
        return score + 8;
    }
    if t_prev == 47 || t_prev == 92 {
        return score + 5;
    }
    if matches!(t_prev, 95 | 45 | 46 | 32 | 39 | 34 | 58) {
        return score + 4;
    }
    if seq_len == 0 && is_upper(t_curr) {
        return score + 2;
    }
    score
}

#[inline]
fn can_match_subsequence(q_fold: &[u32], t_fold: &[u32]) -> bool {
    let mut qi = 0usize;
    let q_len = q_fold.len();
    for &tc in t_fold {
        if qi < q_len && q_fold[qi] == tc {
            qi += 1;
        }
    }
    qi == q_len
}

fn score_non_contiguous(q_raw: &[u32], q_fold: &[u32], t_raw: &[u32], t_fold: &[u32]) -> (i32, Vec<u64>) {
    let q_len = q_raw.len();
    let t_len = t_raw.len();
    if q_len == 0 || t_len < q_len || !can_match_subsequence(q_fold, t_fold) {
        return (0, Vec::new());
    }
    let area = match q_len.checked_mul(t_len) {
        Some(a) if a > 0 && a <= MAX_DP_AREA => a,
        _ => return (0, Vec::new()),
    };
    let mut bits = vec![0u64; (area + 63) >> 6];
    let mut scores = vec![0i32; t_len];
    let mut seq_lens = vec![0i32; t_len];

    for qi in 0..q_len {
        let q_ch = q_raw[qi];
        let q_cf = q_fold[qi];
        let mut left_score = 0i32;
        let mut diag_score = 0i32;
        let mut diag_seq = 0i32;
        let first_row = qi == 0;
        let row_base = qi * t_len;
        for ti in 0..t_len {
            let up_score = scores[ti];
            let up_seq = seq_lens[ti];
            let mut char_score = 0i32;
            if (diag_score != 0 || first_row) && q_cf == t_fold[ti] {
                char_score = compute_char_score(
                    q_ch,
                    ti != 0,
                    if ti != 0 { t_raw[ti - 1] } else { 0 },
                    t_raw[ti],
                    diag_seq,
                );
            }
            let cand = diag_score + char_score;
            if char_score != 0 && cand >= left_score {
                scores[ti] = cand;
                seq_lens[ti] = diag_seq + 1;
                let idx = row_base + ti;
                bits[idx >> 6] |= 1u64 << (idx & 63);
            } else {
                scores[ti] = left_score;
                seq_lens[ti] = 0;
            }
            left_score = scores[ti];
            diag_score = up_score;
            diag_seq = up_seq;
        }
        if left_score == 0 {
            return (0, Vec::new());
        }
    }

    let final_score = scores[t_len - 1];
    if final_score == 0 {
        return (0, Vec::new());
    }
    let mut positions = Vec::with_capacity(q_len);
    let mut q = q_len - 1;
    let mut t = t_len - 1;
    loop {
        let idx = q * t_len + t;
        if ((bits[idx >> 6] >> (idx & 63)) & 1u64) == 0 {
            if t == 0 {
                break;
            }
            t -= 1;
        } else {
            positions.push(t as u64);
            if q == 0 || t == 0 {
                break;
            }
            q -= 1;
            t -= 1;
        }
    }
    positions.reverse();
    (final_score, positions)
}

fn score_contiguous(q_raw: &[u32], q_fold: &[u32], t_raw: &[u32], t_fold: &[u32]) -> (i32, Vec<u64>) {
    let q_len = q_raw.len();
    let t_len = t_raw.len();
    if q_len == 0 || t_len < q_len {
        return (0, Vec::new());
    }
    let mut best_score = 0i32;
    let mut best_start: Option<usize> = None;
    for start in 0..=(t_len - q_len) {
        if t_fold[start..start + q_len] != *q_fold {
            continue;
        }
        let mut score = 0i32;
        for i in 0..q_len {
            let ti = start + i;
            score += compute_char_score(
                q_raw[i],
                ti != 0,
                if ti != 0 { t_raw[ti - 1] } else { 0 },
                t_raw[ti],
                i as i32,
            );
        }
        if score >= best_score {
            best_score = score;
            best_start = Some(start);
        }
    }
    match best_start {
        Some(bs) if best_score > 0 => (best_score, (bs..bs + q_len).map(|x| x as u64).collect()),
        _ => (0, Vec::new()),
    }
}

pub fn parse_input(payload_json: &str) -> Result<RankInput, RankError> {
    let val: Value = serde_json::from_str(payload_json).map_err(|_| RankError {
        message: "invalid JSON payload",
    })?;
    let obj = val.as_object().ok_or(RankError {
        message: "expected JSON object",
    })?;
    let query = obj
        .get("query")
        .and_then(|v| v.as_str())
        .ok_or(RankError {
            message: "invalid query",
        })?
        .to_string();
    let contiguous = obj
        .get("contiguous")
        .and_then(|v| v.as_bool())
        .ok_or(RankError {
            message: "invalid contiguous",
        })?;
    let limit = obj
        .get("limit")
        .and_then(|v| v.as_u64())
        .filter(|&v| v <= MAX_LIMIT as u64)
        .ok_or(RankError {
            message: "invalid limit",
        })? as usize;
    let raw_items = obj
        .get("items")
        .and_then(|v| v.as_array())
        .ok_or(RankError {
            message: "invalid items",
        })?;
    let mut items = Vec::with_capacity(raw_items.len());
    for el in raw_items {
        let s = el.as_str().ok_or(RankError {
            message: "invalid items",
        })?;
        items.push(s.to_string());
    }
    Ok(RankInput {
        query,
        contiguous,
        limit,
        items,
    })
}

pub fn rank_parsed(input: &RankInput) -> RankResult {
    let q_raw: Vec<u32> = input.query.chars().map(|c| c as u32).collect();
    let q_fold: Vec<u32> = q_raw.iter().map(|&c| fold_char(c)).collect();
    let mut t_raw = Vec::new();
    let mut t_fold = Vec::new();
    let mut matches = Vec::new();

    for (i, item) in input.items.iter().enumerate() {
        t_raw.clear();
        t_fold.clear();
        for ch in item.chars() {
            let c = ch as u32;
            t_raw.push(c);
            t_fold.push(fold_char(c));
        }
        let (score, pos) = if input.contiguous {
            score_contiguous(&q_raw, &q_fold, &t_raw, &t_fold)
        } else {
            score_non_contiguous(&q_raw, &q_fold, &t_raw, &t_fold)
        };
        if score > 0 {
            matches.push(RankEntry {
                i: i as u64,
                s: score as i64,
                p: pos,
            });
        }
    }
    matches.sort_by(|a, b| b.s.cmp(&a.s).then_with(|| a.i.cmp(&b.i)));
    let hits = matches.len() as u64;
    matches.truncate(input.limit);
    RankResult { hits, top: matches }
}

pub fn format_result(res: &RankResult) -> String {
    let mut out = String::with_capacity(128);
    let _ = write!(out, "{{\"hits\":{},\"top\":[", res.hits);
    for (idx, e) in res.top.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(out, "{{\"i\":{},\"s\":{},\"p\":[", e.i, e.s);
        for (pi, pos) in e.p.iter().enumerate() {
            if pi > 0 {
                out.push(',');
            }
            let _ = write!(out, "{}", pos);
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    out
}

pub fn rank_commands(payload_json: &str) -> Result<String, RankError> {
    let input = parse_input(payload_json)?;
    Ok(format_result(&rank_parsed(&input)))
}

pub fn result_checksum(res: &RankResult) -> u64 {
    let mut h = res.hits.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for e in &res.top {
        h = h.rotate_left(7) ^ e.i.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h = h.rotate_left(11) ^ (e.s as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
        for &pos in &e.p {
            h = h.wrapping_mul(31).wrapping_add(pos);
        }
    }
    h
}

fn write_out(payload: &[u8], out_ptr: *mut u8, out_cap: usize, out_len: *mut u32, ok_code: i32) -> i32 {
    unsafe {
        *out_len = payload.len() as u32;
    }
    if out_cap < payload.len() {
        return 2;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(payload.as_ptr(), out_ptr, payload.len());
    }
    ok_code
}

/// Two-pass scratch-buffer C ABI matching Blood's `ffi_shim.blood` convention.
#[no_mangle]
pub extern "C" fn rust_fuzzy_call(
    in_ptr: *const u8,
    in_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
    out_len: *mut u32,
) -> i32 {
    if out_len.is_null() {
        return -1;
    }
    let bytes = if in_len == 0 {
        &[]
    } else if in_ptr.is_null() {
        return -1;
    } else {
        unsafe { slice::from_raw_parts(in_ptr, in_len) }
    };
    let s = match std::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => return -1,
    };
    match rank_commands(s) {
        Ok(res) => write_out(res.as_bytes(), out_ptr, out_cap, out_len, 0),
        Err(err) => {
            let err_json = format!("{{\"error_type\":\"ValueError\",\"message\":\"{}\"}}", err.message);
            write_out(err_json.as_bytes(), out_ptr, out_cap, out_len, 1)
        }
    }
}
