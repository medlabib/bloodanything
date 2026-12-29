//! Wrapper around verbatim `librespot/audio/src/range_set.rs` (MIT License)
//! @ commit 15e02e86c72d96dd39d548e3749f00abe39ffdde.

pub mod range_set;

use range_set::{Range, RangeSet};
use serde_json::Value;
use std::fmt::Write;
use std::slice;

pub const MAX_FILE_SIZE: u64 = 1_073_741_824;

#[derive(Clone, Debug)]
pub enum StreamOp {
    Req(usize, usize),
    Recv(usize, usize),
    Drop(usize, usize),
    Evict(usize, usize),
    Seek(usize),
}

#[derive(Clone, Debug)]
pub struct StreamInput {
    pub file_size: usize,
    pub read_ahead: usize,
    pub events: Vec<StreamOp>,
}

#[derive(Clone, Debug)]
pub struct StreamSummary {
    pub dl: u64,
    pub req: u64,
    pub n: u64,
    pub avail: u64,
    pub gaps: u64,
    pub ready: u64,
    pub peak: u64,
    pub iv: Vec<(u64, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimError {
    pub message: &'static str,
}

pub fn parse_input(payload_json: &str) -> Result<StreamInput, SimError> {
    let val: Value = serde_json::from_str(payload_json).map_err(|_| SimError {
        message: "invalid JSON payload",
    })?;
    let obj = val.as_object().ok_or(SimError {
        message: "expected JSON object",
    })?;

    let file_size = obj
        .get("file_size")
        .and_then(|v| v.as_u64())
        .filter(|&v| v >= 1 && v <= MAX_FILE_SIZE)
        .ok_or(SimError {
            message: "invalid file_size",
        })?;
    let read_ahead = obj
        .get("read_ahead")
        .and_then(|v| v.as_u64())
        .filter(|&v| v <= file_size)
        .ok_or(SimError {
            message: "invalid read_ahead",
        })?;
    let raw_events = obj
        .get("events")
        .and_then(|v| v.as_array())
        .ok_or(SimError {
            message: "invalid events",
        })?;

    let mut events = Vec::with_capacity(raw_events.len());
    for raw in raw_events {
        let ev = raw.as_object().ok_or(SimError {
            message: "invalid events",
        })?;
        let op = ev.get("op").and_then(|v| v.as_str()).ok_or(SimError {
            message: "invalid event",
        })?;
        match op {
            "req" | "recv" | "drop" | "evict" => {
                let start = ev.get("start").and_then(|v| v.as_u64()).ok_or(SimError {
                    message: "invalid event",
                })?;
                let len = ev.get("len").and_then(|v| v.as_u64()).ok_or(SimError {
                    message: "invalid event",
                })?;
                if start > file_size || len > file_size - start {
                    return Err(SimError {
                        message: "invalid event",
                    });
                }
                let s = start as usize;
                let l = len as usize;
                events.push(match op {
                    "req" => StreamOp::Req(s, l),
                    "recv" => StreamOp::Recv(s, l),
                    "drop" => StreamOp::Drop(s, l),
                    _ => StreamOp::Evict(s, l),
                });
            }
            "seek" => {
                let pos = ev
                    .get("pos")
                    .and_then(|v| v.as_u64())
                    .filter(|&p| p <= file_size)
                    .ok_or(SimError {
                        message: "invalid event",
                    })?;
                events.push(StreamOp::Seek(pos as usize));
            }
            _ => {
                return Err(SimError {
                    message: "invalid event",
                })
            }
        }
    }

    Ok(StreamInput {
        file_size: file_size as usize,
        read_ahead: read_ahead as usize,
        events,
    })
}

pub fn simulate_parsed(input: &StreamInput) -> StreamSummary {
    let mut downloaded = RangeSet::new();
    let mut requested = RangeSet::new();
    let mut cursor: usize = 0;
    let mut gaps: u64 = 0;
    let mut ready: u64 = 0;
    let mut peak: u64 = 0;

    for ev in &input.events {
        match *ev {
            StreamOp::Req(start, len) => {
                let mut probe = RangeSet::new();
                probe.add_range(&Range::new(start, len));
                let missing = probe.minus(&downloaded);
                requested.add_range_set(&missing);
            }
            StreamOp::Recv(start, len) => {
                let r = Range::new(start, len);
                downloaded.add_range(&r);
                requested.subtract_range(&r);
            }
            StreamOp::Drop(start, len) => {
                requested.subtract_range(&Range::new(start, len));
            }
            StreamOp::Evict(start, len) => {
                downloaded.subtract_range(&Range::new(start, len));
            }
            StreamOp::Seek(pos) => {
                cursor = pos;
                let window = input.read_ahead.min(input.file_size - cursor);
                let mut probe = RangeSet::new();
                probe.add_range(&Range::new(cursor, window));
                let unfetched = probe.minus(&downloaded).minus(&requested);
                gaps += unfetched.len() as u64;
                if downloaded.contained_length_from_value(cursor) >= window {
                    ready += 1;
                }
            }
        }
        let count = downloaded.iter().count() as u64;
        if count > peak {
            peak = count;
        }
    }

    let iv = downloaded
        .iter()
        .take(8)
        .map(|r| (r.start as u64, r.length as u64))
        .collect();

    StreamSummary {
        dl: downloaded.len() as u64,
        req: requested.len() as u64,
        n: downloaded.iter().count() as u64,
        avail: downloaded.contained_length_from_value(cursor) as u64,
        gaps,
        ready,
        peak,
        iv,
    }
}

pub fn format_summary(s: &StreamSummary) -> String {
    let mut out = String::with_capacity(128);
    let _ = write!(
        out,
        "{{\"dl\":{},\"req\":{},\"n\":{},\"avail\":{},\"gaps\":{},\"ready\":{},\"peak\":{},\"iv\":[",
        s.dl, s.req, s.n, s.avail, s.gaps, s.ready, s.peak
    );
    for (i, (start, len)) in s.iv.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "[{},{}]", start, len);
    }
    out.push_str("]}");
    out
}

pub fn simulate_audio_stream(payload_json: &str) -> Result<String, SimError> {
    let input = parse_input(payload_json)?;
    Ok(format_summary(&simulate_parsed(&input)))
}

pub fn summary_checksum(s: &StreamSummary) -> u64 {
    let mut h = s.dl.wrapping_mul(0x9e3779b97f4a7c15);
    h = h.rotate_left(7) ^ s.req.wrapping_mul(0xbf58476d1ce4e5b9);
    h = h.rotate_left(11) ^ s.n.wrapping_mul(0x94d049bb133111eb);
    h = h.rotate_left(13) ^ s.avail;
    h = h.rotate_left(17) ^ s.gaps.wrapping_mul(0x2545f4914f6cdd1d);
    h = h.rotate_left(19) ^ s.ready;
    h = h.rotate_left(23) ^ s.peak;
    for &(st, ln) in &s.iv {
        h = h.wrapping_mul(31).wrapping_add(st).wrapping_mul(31).wrapping_add(ln);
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
/// Return codes: 0 = OK, 1 = ERR_THROWN (JSON error in out_buf), 2 = NEED_RESIZE, -1 = BAD_INPUT.
#[no_mangle]
pub extern "C" fn rust_spotify_call(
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
    match simulate_audio_stream(s) {
        Ok(res) => write_out(res.as_bytes(), out_ptr, out_cap, out_len, 0),
        Err(err) => {
            let err_json = format!("{{\"error_type\":\"ValueError\",\"message\":\"{}\"}}", err.message);
            write_out(err_json.as_bytes(), out_ptr, out_cap, out_len, 1)
        }
    }
}
