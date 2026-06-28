use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use clap::Parser;
use wasmtime::{Engine, Instance, Linker, Memory, Module, Store, TypedFunc};

#[derive(Parser)]
#[command(about = "In-process perso WASM benchmark")]
struct Args {
    /// Path to policy_runtime.wasm
    #[arg(long, env = "PERSO_WASM")]
    wasm: PathBuf,

    /// Path to the policy JSON file
    #[arg(long, default_value = "policies/benchmark.json")]
    policy: PathBuf,

    /// Number of measured iterations
    #[arg(long, default_value_t = 100_000)]
    iterations: usize,

    /// Number of warmup iterations (not measured)
    #[arg(long, default_value_t = 1_000)]
    warmup: usize,

    /// Write per-sample CSV to this path (optional)
    #[arg(long)]
    csv: Option<PathBuf>,

    /// Write summary JSON to this path (optional)
    #[arg(long)]
    json: Option<PathBuf>,
}

// ── WASM host ─────────────────────────────────────────────────────────────────

struct PersoWasm {
    store:    Store<()>,
    memory:   Memory,
    alloc:    TypedFunc<i32, i32>,
    dealloc:  TypedFunc<(i32, i32), ()>,
    init_fn:  TypedFunc<(i32, i32), i32>,
    eval_fn:  TypedFunc<(i32, i32, i32, i32, i32, i32), i32>,
}

impl PersoWasm {
    fn load(wasm_path: &PathBuf) -> Result<Self> {
        let engine   = Engine::default();
        let module   = Module::from_file(&engine, wasm_path)?;
        let linker   = Linker::new(&engine);
        let mut store = Store::new(&engine, ());
        let instance: Instance = linker.instantiate(&mut store, &module)?;

        let memory  = instance.get_memory(&mut store, "memory")
            .ok_or_else(|| anyhow::anyhow!("no 'memory' export"))?;
        let alloc   = instance.get_typed_func::<i32, i32>(&mut store, "alloc")?;
        let dealloc = instance.get_typed_func::<(i32, i32), ()>(&mut store, "dealloc")?;
        let init_fn = instance.get_typed_func::<(i32, i32), i32>(&mut store, "init")?;
        let eval_fn = instance.get_typed_func::<(i32, i32, i32, i32, i32, i32), i32>(
            &mut store, "evaluate")?;

        Ok(Self { store, memory, alloc, dealloc, init_fn, eval_fn })
    }

    fn write_bytes(&mut self, data: &[u8]) -> Result<(i32, i32)> {
        let len = data.len() as i32;
        let ptr = self.alloc.call(&mut self.store, len)?;
        self.memory.write(&mut self.store, ptr as usize, data)?;
        Ok((ptr, len))
    }

    fn read_response(&mut self, ptr: i32) -> Result<String> {
        let mut len_buf = [0u8; 4];
        self.memory.read(&self.store, ptr as usize, &mut len_buf)?;
        let body_len = u32::from_le_bytes(len_buf) as usize;
        let mut body = vec![0u8; body_len];
        self.memory.read(&self.store, ptr as usize + 4, &mut body)?;
        let s = String::from_utf8(body)?;
        self.dealloc.call(&mut self.store, (ptr, (4 + body_len) as i32))?;
        Ok(s)
    }

    fn init(&mut self, policy_json: &str) -> Result<serde_json::Value> {
        let (ptr, len) = self.write_bytes(policy_json.as_bytes())?;
        let result_ptr = self.init_fn.call(&mut self.store, (ptr, len))?;
        let s = self.read_response(result_ptr)?;
        Ok(serde_json::from_str(&s)?)
    }

    fn evaluate(&mut self, tool: &[u8], args: &[u8], ctx: &[u8]) -> Result<serde_json::Value> {
        let (tp, tl) = self.write_bytes(tool)?;
        let (ap, al) = self.write_bytes(args)?;
        let (cp, cl) = self.write_bytes(ctx)?;
        let result_ptr = self.eval_fn.call(&mut self.store, (tp, tl, ap, al, cp, cl))?;
        let s = self.read_response(result_ptr)?;
        Ok(serde_json::from_str(&s)?)
    }
}

// ── Stats ─────────────────────────────────────────────────────────────────────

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
    println!("  min        : {} ns", sorted[0]);
    println!("  p50        : {} ns  ({:.2} µs)", p50,  p50  as f64 / 1_000.0);
    println!("  p95        : {} ns  ({:.2} µs)", p95,  p95  as f64 / 1_000.0);
    println!("  p99        : {} ns  ({:.2} µs)", p99,  p99  as f64 / 1_000.0);
    println!("  mean       : {} ns  ({:.2} µs)", mean, mean as f64 / 1_000.0);
    println!("  max        : {} ns", sorted[n - 1]);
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

    let policy_json = std::fs::read_to_string(&args.policy)
        .map_err(|e| anyhow::anyhow!("cannot read policy '{}': {e}", args.policy.display()))?;

    eprintln!("Loading WASM from {} ...", args.wasm.display());
    let mut wasm = PersoWasm::load(&args.wasm)?;

    eprintln!("Initialising policy ...");
    let init_resp = wasm.init(&policy_json)?;
    anyhow::ensure!(
        init_resp["ok"] == true,
        "init() failed: {}", init_resp
    );

    // Fixed call exercising an All-condition (3 sub-conditions) → deterministic
    // Allow result, representative of a real-world decision under a non-trivial policy.
    let tool = b"deploy_service";
    let call_args = br#"{"replicas":3}"#;
    let call_ctx  = br#"{"role":"supervisor","agent_attrs":{"env":"production","mfa_verified":true},"resource_attrs":{}}"#;

    // Warmup — not measured
    eprintln!("Warmup ({} iterations) ...", args.warmup);
    for _ in 0..args.warmup {
        let r = wasm.evaluate(tool, call_args, call_ctx)?;
        debug_assert_eq!(r["decision"], "Allow", "unexpected decision: {r}");
    }

    // Measure
    eprintln!("Measuring ({} iterations) ...", args.iterations);
    let mut latencies: Vec<u64> = Vec::with_capacity(args.iterations);
    for _ in 0..args.iterations {
        let t0 = Instant::now();
        let _ = wasm.evaluate(tool, call_args, call_ctx)?;
        latencies.push(t0.elapsed().as_nanos() as u64);
    }

    latencies.sort_unstable();
    print_stats("In-Process Benchmark", &latencies);

    if let Some(path) = &args.csv {
        write_csv(path, &latencies)?;
        eprintln!("CSV written to {}", path.display());
    }
    if let Some(path) = &args.json {
        write_json_summary(path, "in-process", &latencies)?;
        eprintln!("JSON written to {}", path.display());
    }

    Ok(())
}
