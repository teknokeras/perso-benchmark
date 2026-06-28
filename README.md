# perso-benchmark

Measures the latency cost of an authorization decision using [perso](https://github.com/teknokeras/perso) — an ABAC policy engine compiled to WASM and embedded in-process — compared to the minimum possible cost of the alternative: a network call to a hosted Policy Decision Point (PDP). The benchmark exists to turn perso's "no network call per decision" claim into a concrete, reproducible number, not just marketing copy.

---

## What is being compared

| Mode | Description |
|------|-------------|
| **In-process** | The perso WASM engine runs inside the same process. A decision is one `evaluate()` call through the WASM boundary: allocate memory, write inputs, execute, read result, free. |
| **Network (localhost PDP)** | A minimal HTTP server (`pdp-server`) runs the *identical* WASM engine and policy. The client sends a `POST /evaluate` request over TCP loopback and waits for the JSON response. |

The PDP server is not artificially slowed. It uses `axum` with keep-alive connections, the same WASM instance reused across requests, and runs on `127.0.0.1` (no simulated WAN). This is the **best case** for the network path — real hosted PDPs will always be slower due to TLS, geographic distance, and queuing.

---

## Results

Measured on **2026-06-28**.

### Hardware & software

| | |
|---|---|
| CPU | Apple M2 Pro (10-core) |
| RAM | 16 GB |
| OS | macOS 26.5.1 (Build 25F80) |
| Rust | 1.94.1 |
| wasmtime | 21.0.1 |

### Latency table

All times in **microseconds (µs)**. Lower is better.

| Metric | In-process WASM | Localhost PDP (HTTP) | Ratio |
|--------|----------------:|---------------------:|------:|
| min    | 1.63 µs         | 33.3 µs              | 20×   |
| p50    | **1.75 µs**     | **50.3 µs**          | **29×** |
| p95    | 2.13 µs         | 87.8 µs              | 41×   |
| p99    | 3.04 µs         | 161.4 µs             | 53×   |
| mean   | 1.87 µs         | 57.8 µs              | 31×   |
| max    | 80.5 µs         | 737.2 µs             | —     |

**The in-process path is ~29× faster at the median and ~53× faster at p99.**

At 1 000 tool calls per second (a moderate MCP workload), the network path adds ~50 ms of pure authorization latency per second. The in-process path adds ~1.75 ms.

### Policy under test

`policies/benchmark.json` — 15 rules across 5 roles, covering every condition type: `NumericCheck`, `StringCheck`, `FieldPresent`, `FieldEquals`, `All`, `Any`, `Not`, and glob expansion. The measured call (`deploy_service`) exercises an `All` condition with three sub-conditions, which is a realistic non-trivial workload.

---

## How to run it yourself

### Prerequisites

```sh
# Rust toolchain (1.75+)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# WASM target (for building the engine)
rustup target add wasm32-unknown-unknown
```

### Step 1 — Build the perso WASM engine

Clone [perso](https://github.com/teknokeras/perso) alongside this repo, then:

```sh
# From inside the perso repo
cargo run -p policy-compiler -- build --output ../perso-benchmark/dist/policy_runtime.wasm
```

Or if you already have a `policy_runtime.wasm`, copy it to `dist/`.

### Step 2 — Build the benchmark binaries

```sh
cd perso-benchmark
cargo build --release
```

### Step 3 — Run the in-process benchmark

```sh
./target/release/in-process-bench \
  --wasm dist/policy_runtime.wasm \
  --csv  results/in-process.csv \
  --json results/in-process.json
```

Runs 1 000 warmup iterations (not measured) then 100 000 measured iterations.

### Step 4 — Run the network benchmark

In one terminal, start the PDP server:

```sh
./target/release/pdp-server --wasm dist/policy_runtime.wasm
```

In another terminal, run the client:

```sh
./target/release/network-bench \
  --csv  results/network.csv \
  --json results/network.json
```

Runs 1 000 warmup requests (not measured) then 10 000 measured requests.

### Optional flags

```
in-process-bench --iterations 200000 --warmup 2000
network-bench    --iterations 20000  --server http://127.0.0.1:3100
```

---

## Methodology

- **Timer**: `std::time::Instant` per iteration — nanosecond resolution, no syscall overhead inside the hot loop.
- **Warmup**: 1 000 iterations before measurement to allow the OS scheduler, branch predictor, and WASM JIT to reach steady state.
- **Sequential**: iterations are not concurrent. This isolates per-decision latency from throughput/parallelism (a separate question).
- **Keep-alive**: the network benchmark uses a persistent TCP connection (one connection reused for all requests) via `reqwest`'s connection pool. Each measured interval starts before `send()` and stops after the full response body is consumed — a complete round-trip.
- **Same decision logic**: both paths use the identical `policy_runtime.wasm` file and the same `evaluate()` call. The PDP server loads the same WASM instance at startup and reuses it — no per-request instantiation overhead.
- **Sorted stats**: p50/p95/p99 are computed from the full sorted sample, not estimated.

---

## What this does NOT prove

- **Feature parity**: hosted PDPs (Permit.io, Cerbos Hub, Axiomatics) provide centralized policy management, real-time policy propagation to many services, audit dashboards, multi-tenancy, and RBAC/ReBAC models. This benchmark measures nothing about those capabilities. perso does not claim to replace them.
- **WAN latency**: the network path runs on `127.0.0.1`. A real hosted PDP adds TLS handshake, geographic RTT (typically 1–100 ms), load balancer queuing, and multi-tenant contention. The localhost numbers are the floor for the network alternative, so the true production gap is larger, not smaller.
- **Throughput**: sequential sequential measurements say nothing about how many decisions per second either system can serve concurrently.
- **All hardware**: results will differ on other CPUs. The WASM JIT (Cranelift, via wasmtime) may behave differently on x86-64 vs ARM.
- **Production perso overhead**: the measured path includes the full WASM FFI round-trip (alloc/write/call/read/dealloc). A future native Rust embedding would be faster still; this benchmark measures the current WASM boundary cost.

---

## Repo structure

```
perso-benchmark/
├── Cargo.toml                  workspace
├── policies/
│   └── benchmark.json          15-rule realistic policy
├── crates/
│   ├── in-process-bench/       loads perso.wasm, measures 100 000 evaluate() calls
│   ├── pdp-server/             axum HTTP server exposing POST /evaluate via perso.wasm
│   └── network-bench/          HTTP client, measures 10 000 round-trips to pdp-server
├── dist/
│   └── policy_runtime.wasm     compiled perso engine (not committed — build from source)
└── results/
    ├── in-process.json         summary stats
    ├── in-process.csv          per-sample latencies (100 000 rows)
    ├── network.json            summary stats
    └── network.csv             per-sample latencies (10 000 rows)
```
