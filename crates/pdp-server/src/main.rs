use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use axum::{extract::State, routing::post, Json, Router};
use clap::Parser;
use wasmtime::{Engine, Instance, Linker, Memory, Module, Store, TypedFunc};

#[derive(Parser)]
#[command(about = "Minimal PDP HTTP server backed by perso WASM — for benchmark comparison")]
struct Args {
    /// Path to policy_runtime.wasm
    #[arg(long, env = "PERSO_WASM")]
    wasm: PathBuf,

    /// Path to the policy JSON file
    #[arg(long, default_value = "policies/benchmark.json")]
    policy: PathBuf,

    /// Port to listen on
    #[arg(long, default_value_t = 3100)]
    port: u16,
}

// ── WASM host (identical ABI to in-process-bench) ────────────────────────────

struct PersoWasm {
    store:    Store<()>,
    memory:   Memory,
    alloc:    TypedFunc<i32, i32>,
    dealloc:  TypedFunc<(i32, i32), ()>,
    init_fn:  TypedFunc<(i32, i32), i32>,
    eval_fn:  TypedFunc<(i32, i32, i32, i32, i32, i32), i32>,
}

// Store<()> is Send when () is Send (it is).
unsafe impl Send for PersoWasm {}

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

// ── Axum handler ──────────────────────────────────────────────────────────────

type AppState = Arc<Mutex<PersoWasm>>;

/// POST /evaluate
/// Body: { "tool": "...", "args": {...}, "ctx": { "role": "...", "agent_attrs": {...}, "resource_attrs": {...} } }
async fn evaluate_handler(
    State(state): State<AppState>,
    body: axum::body::Bytes,
) -> Json<serde_json::Value> {
    let req: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return Json(serde_json::json!({ "error": format!("bad JSON: {e}") })),
    };

    let tool = match req["tool"].as_str() {
        Some(t) => t.as_bytes().to_vec(),
        None    => return Json(serde_json::json!({ "error": "missing field 'tool'" })),
    };
    let args_str = req["args"].to_string().into_bytes();
    let ctx_str  = req["ctx"].to_string().into_bytes();

    // Lock is held only for the duration of the WASM call — no await inside.
    let result = {
        let mut guard = state.lock().unwrap();
        guard.evaluate(&tool, &args_str, &ctx_str)
    };

    match result {
        Ok(v)  => Json(v),
        Err(e) => Json(serde_json::json!({ "error": e.to_string() })),
    }
}

// ── main ──────────────────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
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

    let state: AppState = Arc::new(Mutex::new(wasm));

    let app = Router::new()
        .route("/evaluate", post(evaluate_handler))
        .with_state(state);

    let addr = format!("127.0.0.1:{}", args.port);
    eprintln!("PDP server ready on http://{}", addr);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}
