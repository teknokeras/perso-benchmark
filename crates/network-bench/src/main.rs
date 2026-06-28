use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use clap::Parser;

#[derive(Parser)]
#[command(about = "Network-round-trip benchmark against the perso PDP server")]
struct Args {
    /// Base URL of the PDP server
    #[arg(long, default_value = "http://127.0.0.1:3100")]
    server: String,

    /// Number of measured iterations
    #[arg(long, default_value_t = 10_000)]
    iterations: usize,

    /// Number of warmup requests (not measured)
    #[arg(long, default_value_t = 1_000)]
    warmup: usize,

    /// Write per-sample CSV to this path (optional)
    #[arg(long)]
    csv: Option<PathBuf>,

    /// Write summary JSON to this path (optional)
    #[arg(long)]
    json: Option<PathBuf>,
}

// ── Stats (same logic as in-process-bench) ────────────────────────────────────

fn percentile(sorted: &[u64], p: f64) -> u64 {
    let idx = ((p / 100.0) * (sorted.len().saturating_sub(1)) as f64).round() as usize;
    sorted[idx]
}

fn print_stats(label: &str, sorted: &[u64]) {
    let n    = sorted.len();
    let mean = sorted.iter().sum::<u64>() / n as u64;
    let p50  = percentile(sorted, 50.0);
    let p95  = percentile(sorted, 95.0);
    let p99  = percentile(sorted, 99.0);

    println!("=== {} ===", label);
    println!("  iterations : {}", n);
    println!("  min        : {} ns  ({:.2} µs)", sorted[0], sorted[0] as f64 / 1_000.0);
    println!("  p50        : {} ns  ({:.2} µs)", p50,  p50  as f64 / 1_000.0);
    println!("  p95        : {} ns  ({:.2} µs)", p95,  p95  as f64 / 1_000.0);
    println!("  p99        : {} ns  ({:.2} µs)", p99,  p99  as f64 / 1_000.0);
    println!("  mean       : {} ns  ({:.2} µs)", mean, mean as f64 / 1_000.0);
    println!("  max        : {} ns  ({:.2} µs)", sorted[n - 1], sorted[n - 1] as f64 / 1_000.0);
}

fn write_csv(path: &PathBuf, samples: &[u64]) -> Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(path)?;
    writeln!(f, "latency_ns")?;
    for &v in samples {
        writeln!(f, "{}", v)?;
    }
    Ok(())
}

fn write_json_summary(path: &PathBuf, label: &str, sorted: &[u64]) -> Result<()> {
    let n    = sorted.len();
    let mean = sorted.iter().sum::<u64>() / n as u64;
    let obj = serde_json::json!({
        "label":      label,
        "iterations": n,
        "min_ns":     sorted[0],
        "p50_ns":     percentile(sorted, 50.0),
        "p95_ns":     percentile(sorted, 95.0),
        "p99_ns":     percentile(sorted, 99.0),
        "mean_ns":    mean,
        "max_ns":     sorted[n - 1],
    });
    std::fs::write(path, serde_json::to_string_pretty(&obj)?)?;
    Ok(())
}

// ── main ──────────────────────────────────────────────────────────────────────

fn main() -> Result<()> {
    let args = Args::parse();

    let url = format!("{}/evaluate", args.server);

    // Same call as in-process-bench — identical decision logic, only the
    // transport changes.
    let body = serde_json::json!({
        "tool": "deploy_service",
        "args": { "replicas": 3 },
        "ctx": {
            "role": "supervisor",
            "agent_attrs": { "env": "production", "mfa_verified": true },
            "resource_attrs": {}
        }
    });
    let body_bytes = serde_json::to_vec(&body)?;

    let client = reqwest::blocking::Client::builder()
        .pool_max_idle_per_host(1) // keep-alive, one connection — same as a real embedded client
        .build()?;

    // Connectivity check
    eprintln!("Connecting to {} ...", url);
    client
        .post(&url)
        .header("Content-Type", "application/json")
        .body(body_bytes.clone())
        .send()
        .map_err(|e| anyhow::anyhow!("server not reachable at {url}: {e}"))?;

    // Warmup
    eprintln!("Warmup ({} requests) ...", args.warmup);
    for _ in 0..args.warmup {
        client
            .post(&url)
            .header("Content-Type", "application/json")
            .body(body_bytes.clone())
            .send()?;
    }

    // Measure
    eprintln!("Measuring ({} requests) ...", args.iterations);
    let mut latencies: Vec<u64> = Vec::with_capacity(args.iterations);
    for _ in 0..args.iterations {
        let t0 = Instant::now();
        let resp = client
            .post(&url)
            .header("Content-Type", "application/json")
            .body(body_bytes.clone())
            .send()?;
        // Consume the body so the round-trip is complete before stopping the timer.
        let _body = resp.bytes()?;
        latencies.push(t0.elapsed().as_nanos() as u64);
    }

    latencies.sort_unstable();
    print_stats("Network Benchmark (localhost PDP)", &latencies);

    if let Some(path) = &args.csv {
        write_csv(path, &latencies)?;
        eprintln!("CSV written to {}", path.display());
    }
    if let Some(path) = &args.json {
        write_json_summary(path, "network", &latencies)?;
        eprintln!("JSON written to {}", path.display());
    }

    Ok(())
}
