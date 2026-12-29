use spotify_audio_rangeset_orig::{
    parse_input, simulate_audio_stream, simulate_parsed, summary_checksum,
};
use std::hint::black_box;
use std::io::{self, BufRead, Write};
use std::time::Instant;

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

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
            match simulate_audio_stream(&payload) {
                Ok(res) => {
                    let s = serde_json::json!({"ok": true, "value": res});
                    writeln!(out, "{}", s).unwrap();
                }
                Err(e) => {
                    let s = serde_json::json!({"ok": false, "error_type": "ValueError", "message": e.message});
                    writeln!(out, "{}", s).unwrap();
                }
            }
        }
        out.flush().unwrap();
        return;
    }

    if args.get(1).map(|s| s.as_str()) == Some("--bench") {
        let mode = args.get(2).map(|s| s.as_str()).unwrap_or("inproc");
        let iters: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(200);
        let samples: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(15);
        let warmup: usize = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(50);

        let mut payloads = Vec::new();
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            let line = line.expect("read stdin");
            if !line.trim().is_empty() {
                payloads.push(line);
            }
        }
        assert!(!payloads.is_empty(), "need at least one payload");
        let parsed: Vec<_> = payloads
            .iter()
            .map(|p| parse_input(p).expect("valid payload"))
            .collect();
        let n = parsed.len();

        let mut raw_samples = Vec::with_capacity(samples);
        let mut checksum: u64 = 0;

        if mode == "inproc" {
            let mut warm_chk: u64 = 0;
            for _ in 0..warmup {
                for i in 0..iters {
                    let s = simulate_parsed(black_box(&parsed[i % n]));
                    warm_chk ^= summary_checksum(&s);
                }
            }
            let _ = black_box(warm_chk);
            for _ in 0..samples {
                let mut batch_chk: u64 = 0;
                let t0 = Instant::now();
                for i in 0..iters {
                    let s = simulate_parsed(black_box(&parsed[i % n]));
                    batch_chk = batch_chk.wrapping_add(summary_checksum(&s));
                }
                let dt_ns = t0.elapsed().as_nanos() as f64;
                checksum = checksum.wrapping_add(black_box(batch_chk));
                raw_samples.push(dt_ns / (iters as f64) / 1000.0);
            }
        } else {
            let mut warm_chk: u64 = 0;
            for _ in 0..warmup {
                for i in 0..iters {
                    let r = simulate_audio_stream(black_box(&payloads[i % n])).unwrap();
                    warm_chk ^= r.len() as u64;
                }
            }
            let _ = black_box(warm_chk);
            for _ in 0..samples {
                let mut batch_chk: u64 = 0;
                let t0 = Instant::now();
                for i in 0..iters {
                    let r = simulate_audio_stream(black_box(&payloads[i % n])).unwrap();
                    batch_chk = batch_chk.wrapping_add(r.len() as u64);
                }
                let dt_ns = t0.elapsed().as_nanos() as f64;
                checksum = checksum.wrapping_add(black_box(batch_chk));
                raw_samples.push(dt_ns / (iters as f64) / 1000.0);
            }
        }

        let mut sorted = raw_samples.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "{{\"mode\":\"{}\",\"p50_us\":{:.4},\"p95_us\":{:.4},\"p99_us\":{:.4},\"checksum\":\"{}\",\"samples\":{:?}}}",
            mode,
            percentile(&sorted, 0.50),
            percentile(&sorted, 0.95),
            percentile(&sorted, 0.99),
            checksum,
            raw_samples
        );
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
                    let s = simulate_parsed(black_box(&parsed[i]));
                    warm_chk ^= summary_checksum(&s);
                }
            }
        } else {
            for _ in 0..warmup {
                for i in 0..n {
                    let r = simulate_audio_stream(black_box(&payloads[i])).unwrap();
                    warm_chk ^= r.len() as u64;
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
                    let s = simulate_parsed(black_box(&parsed[i % n]));
                    batch_chk = batch_chk.wrapping_add(summary_checksum(&s));
                }
            } else {
                for i in 0..iters {
                    let r = simulate_audio_stream(black_box(&payloads[i % n])).unwrap();
                    batch_chk = batch_chk.wrapping_add(r.len() as u64);
                }
            }
            let dt_ns = t0.elapsed().as_nanos() as u64;
            let batch_chk = black_box(batch_chk);
            writeln!(out, "{} {}", dt_ns, batch_chk).unwrap();
            out.flush().unwrap();
        }
        return;
    }

    eprintln!("Usage: spotify_rangeset_bench --verify-jsonl | --bench <inproc|json> <iters> <samples> <warmup> | --server <inproc|json> <warmup>");
    std::process::exit(2);
}
