PERSO-BENCHMARK — BUILD SPEC FOR CLAUDE CODE
==============================================

CONTEXT
-------
perso (https://github.com/teknokeras/perso) is a Rust/WASM ABAC policy
engine for MCP tool-call authorization, designed to be embedded
directly in a host process — no control plane, no SaaS account, no
network call per decision. This repo (perso-benchmark) exists to
PROVE that "no network call per decision" claim with real measured
numbers, not just assert it.

The core comparison: how long does an authorization decision take
when perso's WASM engine runs in-process, versus how long the same
decision takes if it had to go over a network round-trip to a hosted
policy decision point (PDP) — the architecture used by platform tools
like Permit.io, Cerbos Hub, Axiomatics, etc.

GOAL
----
Build a benchmark harness that:
1. Loads the perso WASM engine in-process and times N evaluate() calls
   against a realistic policy.
2. Simulates the network-call alternative by running a tiny local HTTP
   server that does the SAME evaluation logic, and times N HTTP
   round-trips to it from a separate client process.
3. Reports p50, p95, p99, and mean latency for both, with a clear
   methodology writeup so the numbers are reproducible and defensible.

This needs to be HONEST, not flattering. Don't inflate the gap. Use a
fair simulated PDP (don't make it artificially slow), report hardware
specs, and include a caveats section about what this benchmark does
and does not prove.

REPO STRUCTURE TO CREATE
-------------------------
perso-benchmark/
├── README.md                 — methodology, how to run, results, caveats
├── Cargo.toml                 — Rust workspace
├── policies/
│   └── benchmark.json         — a realistic policy (10-20 rules, mix of
│                                 condition types: NumericCheck, FieldEquals,
│                                 FieldPresent, StringCheck, All/Any) —
│                                 reuse the shape from perso's own
│                                 policies/example.json if helpful
├── crates/
│   ├── in-process-bench/      — loads perso.wasm via wasmtime, runs N
│   │                             evaluate() calls in a tight loop,
│   │                             records per-call latency (use
│   │                             std::time::Instant, NOT wall-clock
│   │                             timers with syscall overhead)
│   ├── pdp-server/             — a minimal HTTP server (axum or actix-web)
│   │                             exposing POST /evaluate, which internally
│   │                             calls the SAME perso WASM evaluate()
│   │                             logic — this is critical: the PDP server
│   │                             must do the IDENTICAL decision logic,
│   │                             so the only variable being measured is
│   │                             the network round-trip, not different
│   │                             policy engines
│   └── network-bench/          — an HTTP client that sends N requests to
│                                  pdp-server (running on localhost) and
│                                  records per-call latency, same way as
│                                  in-process-bench
└── results/
    └── (generated benchmark output — CSVs or JSON, plus a results.md
        with a summary table, committed after a real run)

IMPLEMENTATION NOTES
---------------------
- Use the wasmtime crate the same way perso's own embedding examples do
  (see perso/crates/policy-test/src/lib.rs for the alloc/write/call/
  read/dealloc pattern) — don't reinvent the ABI calling convention.
- For pdp-server, localhost is fine — don't simulate WAN latency or
  add artificial delay. The point is to measure the REAL minimum cost
  of "network call" even in the best case (same machine). If anything
  this makes perso's case more conservative/credible, not less: even
  a same-machine localhost network call has overhead vs. in-process.
- Warm up before measuring: run ~1000 throwaway iterations first to
  avoid JIT/cache cold-start skewing results, then measure the real N
  (suggest N = 100,000 for in-process, N = 10,000 for network — fewer
  for network since it's slower and you don't want the benchmark
  itself to take forever).
- Run iterations sequentially, not concurrently, for the baseline
  numbers — concurrency is a separate, secondary benchmark you could
  add later but isn't the primary claim.
- Pin CPU frequency scaling / report whether the machine was under
  load if possible. At minimum, report: OS, CPU model, Rust version,
  wasmtime version, date the benchmark was run.
- Compute and report p50/p95/p99/mean/min/max — not just an average,
  since tail latency matters more for this kind of claim than mean.

README.md MUST INCLUDE
------------------------
1. One-paragraph summary of what's being compared and why it matters
   (link back to perso and perso-demo).
2. "How to run it yourself" — exact commands, so a skeptical reader
   can reproduce the numbers on their own machine.
3. Results table (p50/p95/p99/mean) for both in-process and network,
   plus the delta, clearly labeled with hardware/software specs and
   the date it was run.
4. A "What this does NOT prove" section — explicitly state: this
   measures only the decision-latency cost, not feature completeness;
   a hosted PDP has legitimate advantages this benchmark doesn't
   capture (centralized policy management across many services,
   audit/observability dashboards, multi-tenancy) — perso is not
   claiming to replace those use cases, just to be faster for the
   embedded use case it targets.

AFTER BUILDING
----------------
Once the harness runs end to end:
1. Actually run it and commit the real results (do not fabricate or
   estimate numbers — if something doesn't run, fix it or report the
   failure, don't guess at plausible-looking output).
2. Flag anything that seems off (e.g. if in-process latency comes out
   suspiciously close to network latency, that's a bug to investigate,
   not a result to report uncritically).