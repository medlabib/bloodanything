use powertoys_cmdpal_fuzzy_rs::{parse_input, rank_commands, rank_parsed, result_checksum};
use std::hint::black_box;
use std::io::{self, BufRead, Write};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("--verify-jsonl") {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut out = io::BufWriter::new(stdout.lock());
        for line in stdin.lock().lines() {
            let line = line.expect("read stdin");
            if line.trim().is_empty() {
                continue;
            }
            let payload: String = serde_json::from_str(&line).expect("decode json string");
            match rank_commands(&payload) {
                Ok(res) => writeln!(out, "{}", serde_json::json!({"ok": true, "value": res})).unwrap(),
                Err(e) => writeln!(
                    out,
                    "{}",
                    serde_json::json!({"ok": false, "error_type": "ValueError", "message": e.message})
                )
                .unwrap(),
            }
        }
        out.flush().unwrap();
        return;
    }

    if args.get(1).map(|s| s.as_str()) == Some("--server") {
        let mode = args.get(2).map(|s| s.as_str()).unwrap_or("inproc");
        let warmup: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(50);
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut out = io::BufWriter::new(stdout.lock());
        let mut payloads = Vec::new();
        let mut lines = stdin.lock().lines();
        while let Some(Ok(line)) = lines.next() {
            if line == "---" {
                break;
            }
            if !line.trim().is_empty() {
                payloads.push(line);
            }
        }
        let parsed: Vec<_> = payloads
            .iter()
            .map(|p| parse_input(p).expect("valid payload"))
            .collect();
        let n = parsed.len();
        let mut warm_chk: u64 = 0;
        if mode == "inproc" {
            for _ in 0..warmup {
                for i in 0..n {
                    warm_chk ^= result_checksum(&rank_parsed(black_box(&parsed[i])));
                }
            }
        } else {
            for _ in 0..warmup {
                for i in 0..n {
                    warm_chk ^= rank_commands(black_box(&payloads[i])).unwrap().len() as u64;
                }
            }
        }
        let _ = black_box(warm_chk);
        writeln!(out, "READY").unwrap();
        out.flush().unwrap();
        for line in lines {
            let line = line.expect("read cmd");
            let t = line.trim();
            if t == "QUIT" || t.is_empty() {
                break;
            }
            let iters: usize = t.parse().expect("iters");
            let mut batch_chk: u64 = 0;
            let t0 = Instant::now();
            if mode == "inproc" {
                for i in 0..iters {
                    batch_chk = batch_chk.wrapping_add(result_checksum(&rank_parsed(black_box(&parsed[i % n]))));
                }
            } else {
                for i in 0..iters {
                    batch_chk = batch_chk.wrapping_add(rank_commands(black_box(&payloads[i % n])).unwrap().len() as u64);
                }
            }
            let dt_ns = t0.elapsed().as_nanos() as u64;
            let batch_chk = black_box(batch_chk);
            writeln!(out, "{} {}", dt_ns, batch_chk).unwrap();
            out.flush().unwrap();
        }
        return;
    }

    eprintln!("Usage: powertoys_fuzzy_bench --verify-jsonl | --server <inproc|json> <warmup>");
    std::process::exit(2);
}
