# `rul-sqlite` × Harvard Dataverse PoC Results

This document records the reproducible environment, exact verification commands, exact-equality / recall / WASM size gates, live demo screenshots, careful multi-workload benchmarks, and honest engineering trade-offs for **PoC 1A** (`poc/rulite/search-service/`) and **PoC 1B** (`poc/rulite/wasm-tabular-previewer/`).

All work lives strictly under `poc/rulite/` with zero changes to Dataverse's Java/Payara/PostgreSQL core and `0 unsafe` (`#![forbid(unsafe_code)]`) across all PoC Rust code.

---

## 1. Environment & Pinned Versions

| Field | Value |
|---|---|
| Host OS / Kernel | `Linux devbox 6.18.65 #1-DevBox SMP PREEMPT_DYNAMIC @1795419406 x86_64 x86_64 x86_64 GNU/Linux` |
| CPU | `Intel(R) Xeon(R) CPU @ 2.30GHz` — 4 vCPUs (`avx2`, `fma`, `bmi1`, `bmi2`, `f16c`, `sse4_2`) |
| RAM | 15 GiB total (8.0 GiB swap, unused) |
| Rust Toolchain | `rustc 1.100.1 (20ddd0171 2026-11-25)` / `cargo 1.100.1 (3acc79c0c 2026-11-05)` |
| WASM Bindgen CLI | `wasm-bindgen 0.2.130` |
| Node.js / Python | `node v22.23.5` / `Python 3.12.16` |
| Pinned `AIKitLLC/rul-sqlite` | `51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf` (v0.3.0) |
| Pinned `AIKitLLC/rul` (transitive) | `bd5af9906d32abcb6c21cfef3bcbdf03f9902278` (v1.3.1) |

---

## 2. Gate Summary (Exact-Equality, Recall, Lint, & Size)

| Gate | Target | Result | Measured Evidence |
|---|---|---|---|
| PoC 1A `0 unsafe` | `poc/rulite/search-service/` | **PASS** | `#![forbid(unsafe_code)]` in `lib.rs`, `main.rs`, `bin/bench.rs`, `tests/http_integration.rs` |
| PoC 1A Clippy | `cargo clippy --all-targets -- -D warnings` | **PASS** | 0 warnings, 0 errors |
| PoC 1A HTTP Integration | `GET /health`, `GET /search` (direct & `?params=`), `POST /search` (unfiltered, pre-filtered, `filterQueries`, raw vector, Dataverse envelope, 400 validation) | **PASS** | Bit-exact `PID` and `f64` `Distance` vs brute-force oracle over live loopback TCP (`serde_json` `float_roundtrip`) |
| PoC 1A Recall & Exactness (`100k × 128` uniform) | `recall@10 == 1.0000` & bit-exact `f64` order vs brute-force oracle (unfiltered & 12.5%-filtered) | **PASS** | Exact mmap bit-exact; SQ8+rerank (`R=128`) `recall@10 = 1.0000` bit-exact (10/10 gate queries, unfiltered & filtered); zero-alloc hot paths bit-exact |
| PoC 1A Recall & Exactness (`100k × 128` clustered) | `recall@10 == 1.0000` & bit-exact `f64` order vs brute-force oracle (unfiltered & 12.5%-filtered) | **PASS** | Exact mmap bit-exact; SQ8+rerank (`R=128`) `recall@10 = 1.0000` bit-exact; optional `RULH1` HNSW `recall@10 = 1.0000` with bit-exact `f64` distances |
| PoC 1A Recall & Exactness (`100k × 768` uniform) | `recall@10 == 1.0000` & bit-exact `f64` order vs brute-force oracle (unfiltered & 12.5%-filtered) | **PASS** | Exact mmap bit-exact; SQ8+rerank (`R=128`) `recall@10 = 1.0000` bit-exact (5/5 gate queries, unfiltered & filtered) |
| PoC 1A Recall & Exactness (`100k × 768` clustered) | `recall@10 == 1.0000` & bit-exact `f64` order vs brute-force oracle (unfiltered & 12.5%-filtered) | **PASS** | Exact mmap bit-exact; SQ8+rerank (`R=128`) `recall@10 = 1.0000` bit-exact (5/5 gate queries, unfiltered & filtered) |
| PoC 1B External Tool Manifests | `rulite-tabular-previewer.json` (`text/tab-separated-values`) & `rulite-csv-previewer.json` (`text/csv`) | **PASS** | Validated `scope="file"`, `types=["preview","explore"]`, `{fileId}`, `{siteUrl}`, `allowedApiCalls` with no reserved auth params |
| PoC 1B WASM Size Budget | `raw <= 419,000 B`, `gzip -9 <= 133,000 B` | **PASS** | `raw = 370,547 B`, `gzip -9 = 124,265 B` (`rul-sqlite/wasm/check_size.py`, `mtime=0`; `125,311 B` via Node `zlib.gzipSync`) |
| PoC 1B 100k & 1M Tabular Exactness | `node test_previewer.mjs` & `node bench_previewer.mjs` vs independent plain-JS reference | **PASS** | **156 / 156** checks passed in `test_previewer.mjs` + bit-exact across 100k and 1M rows in `bench_previewer.mjs`; **0 console errors** in live Chromium |

---

## 3. Live Demo Screenshots & Visual Summary

### PoC 1B — Browser Tabular Previewer Live in Chromium (100,000 Rows via Dataverse `?fileId=100000&siteUrl=...`)

Captured live in headless Chromium (`1280×1020`, **0 console errors**) loading a 100,000-row (`4.27 MB`) `.tab` dataset through the Dataverse `?fileId=100000&siteUrl=...` flow with zero COOP/COEP headers (`WASM ready (no COOP/COEP)`): `COUNT/SUM` in **0.20 ms**, `WHERE pub_year >= 2020` in **1.30 ms**, PK range `[25000, 37500)` in **0.10 ms**, and `GROUP BY subject` (8 dictionary-encoded categories) in **0.50 ms**.

![PoC 1B live Chromium 100,000-row Dataverse previewer](assets/poc1b_previewer_100k_live.png)

Built-in standalone `sample.tab` fallback view (24 rows × 7 cols):

![PoC 1B built-in sample.tab previewer](assets/poc1b_previewer_sample.png)

### Benchmark Summary Charts

![PoC 1A Search Service Benchmarks](assets/poc1a_search_benchmarks.png)

![PoC 1B WASM Tabular Previewer Benchmarks](assets/poc1b_wasm_benchmarks.png)

---

## 4. PoC 1A — External Semantic / Hybrid Search Service (`poc/rulite/search-service/`)

### 4.1 Exact Commands Run

```bash
cd poc/rulite/search-service

# Lint + HTTP integration suite
cargo clippy --all-targets -- -D warnings
cargo test --locked -- --nocapture

# Build release binaries with native AVX2/FMA codegen
RUSTFLAGS="-C target-cpu=native" cargo build --release --locked --bin dataverse-rulite-search --bin bench

# Full 4-cell core benchmark matrix (exact-equality + recall@10 == 1.0000 gate BEFORE timing)
RUSTFLAGS="-C target-cpu=native" target/release/bench --rows 100000 --dim 128 --dist both --hnsw --queries 50 --gate-queries 10 --rerank-k 128
RUSTFLAGS="-C target-cpu=native" target/release/bench --rows 100000 --dim 128 --dist uniform --cold-only --queries 50 --gate-queries 10 --rerank-k 128
RUSTFLAGS="-C target-cpu=native" target/release/bench --rows 100000 --dim 128 --dist clustered --hnsw --cold-only --queries 50 --gate-queries 10 --rerank-k 128
RUSTFLAGS="-C target-cpu=native" target/release/bench --rows 100000 --dim 768 --dist uniform --queries 25 --gate-queries 5 --rerank-k 128
RUSTFLAGS="-C target-cpu=native" target/release/bench --rows 100000 --dim 768 --dist uniform --cold-only --queries 25 --gate-queries 5 --rerank-k 128
RUSTFLAGS="-C target-cpu=native" target/release/bench --rows 100000 --dim 768 --dist clustered --queries 25 --gate-queries 5 --rerank-k 128
RUSTFLAGS="-C target-cpu=native" target/release/bench --rows 100000 --dim 768 --dist clustered --cold-only --queries 25 --gate-queries 5 --rerank-k 128

# Live end-to-end HTTP/1.1 benchmark against running dataverse-rulite-search (100k x 128 clustered)
./target/release/dataverse-rulite-search \
  --bind 127.0.0.1:8090 \
  --data-dir /tmp/dataverse_rulite_bench/clustered_100000x128 \
  --rows 100000 --dim 128 --dist clustered --rerank-k 128 &
SRV_PID=$!
node bench_http.mjs --url http://127.0.0.1:8090 --dim 128 --reqs 200 --warmup 20 --pid "$SRV_PID"
```

### 4.2 Index Build, Persist, & Cold Reopen Telemetry (`Metric::Cosine`, 100,000 datasets)

| Workload | Raw `.vec` | Ingest + Flush | `RULQ1` SQ8 Persist (`disk`) | `RULH1` HNSW Persist (`disk` / `ram`) | Cold Reopen (fresh process) | Cold-Open Heap Delta (`RssAnon` / `Private_Dirty`) | Bench-Loop Heap Delta (`RssAnon` / `Private_Dirty`) |
|---|---:|---:|---:|---:|---:|---:|---:|
| `100k × 128` uniform (SQ8) | 48.83 MiB | 356.77 ms | 97.83 ms (12.22 MiB) | — | **0.255 ms** | 0.16 → 0.19 MiB / 0.16 → 0.19 MiB | **+0.00 KiB / +0.00 KiB** (`VmRSS=69.92 MiB`, `RssAnon=3.62 MiB`) |
| `100k × 128` clustered (SQ8 + HNSW) | 48.83 MiB | 795.96 ms | 117.27 ms (12.22 MiB) | 11,490.08 ms (13.32 MiB / 13.95 MiB) | **51.808 ms** (36.20 ms warm FS) | 0.16 → 14.29 MiB / 0.77 → 15.60 MiB | **+0.00 KiB / +0.00 KiB** (`VmRSS=82.47 MiB`, `RssAnon=16.16 MiB`) |
| `100k × 768` uniform (SQ8) | 292.97 MiB | 1,821.20 ms | 905.48 ms (73.25 MiB) | — | **0.279 ms** | 0.16 → 0.18 MiB / 0.79 → 1.31 MiB | **+4.00 KiB / +4.00 KiB** (`VmRSS=375.23 MiB`, `RssAnon=3.77 MiB`) |
| `100k × 768` clustered (SQ8) | 292.97 MiB | 4,058.38 ms | 892.50 ms (73.25 MiB) | — | **0.476 ms** | 0.16 → 0.18 MiB / 0.16 → 0.19 MiB | **+0.00 KiB / +0.00 KiB** (`VmRSS=372.54 MiB`, `RssAnon=1.05 MiB`) |

*Automatic `DataShapeProfile` probe diagnostics in `rulite-vec`:*
- `100k × 128` uniform: `regime: UniformHighDim`, `cluster_contrast: 1.138`, `est_lid: 51.30`
- `100k × 128` clustered: `regime: Clustered`, `cluster_contrast: 2.599`, `est_lid: 1.70`
- `100k × 768` uniform: `regime: UniformHighDim`, `cluster_contrast: 1.050`, `est_lid: 142.64`
- `100k × 768` clustered: `regime: Clustered`, `cluster_contrast: 2.545`, `est_lid: 1.66`

### 4.3 Core Query Latency & Throughput (Isolated Cold-Reopen Runs, `top-10`, `rerank_k = 128`)

#### `100k × 128` Uniform (Worst-Case Intrinsic Dimensionality) — 50 queries after 4 warmups

| Mode | Recall@10 vs Oracle | p50 (ms) | p99 (ms) | QPS |
|---|---:|---:|---:|---:|
| Unfiltered Exact mmap | 1.0000 (bit-exact) | 6.811 | 10.316 | 138.5 |
| Unfiltered SQ8 + rerank (`policy`, parallel) | 1.0000 (bit-exact) | **1.387** | 4.164 | **674.4** |
| Unfiltered SQ8 + rerank (`hot-scratch`, 1T zero-alloc) | 1.0000 (bit-exact) | 2.552 | 3.246 | 385.2 |
| 12.5%-Filtered Exact mmap (`collection_id == 0`) | 1.0000 (bit-exact) | 7.045 | 13.982 | 133.6 |
| 12.5%-Filtered SQ8 + rerank (`policy`) | 1.0000 (bit-exact) | 1.077 | 4.248 | 812.0 |
| 12.5%-Filtered SQ8 + rerank (`hot-scratch`, 1T zero-alloc) | 1.0000 (bit-exact) | **1.000** | **1.202** | **993.1** |

*(In the warm build-then-run invocation on the same workload, Unfiltered SQ8 `policy` reached `1.155 ms` p50 / `862.9 QPS` and 12.5%-Filtered SQ8 `hot-scratch` reached `0.888 ms` p50 / `1,103.7 QPS`.)*

#### `100k × 128` Clustered Gaussian (64 Topic Centroids) — 50 queries after 4 warmups

| Mode | Recall@10 vs Oracle | p50 (ms) | p99 (ms) | QPS |
|---|---:|---:|---:|---:|
| Unfiltered Exact mmap | 1.0000 (bit-exact) | 6.603 | 14.458 | 146.3 |
| Unfiltered SQ8 + rerank (`policy`, parallel) | 1.0000 (bit-exact) | 1.117 | 1.381 | 882.9 |
| Unfiltered SQ8 + rerank (`hot-scratch`, 1T zero-alloc) | 1.0000 (bit-exact) | 2.211 | 2.432 | 451.1 |
| Unfiltered HNSW (`RULH1` persisted sidecar) | **1.0000** (bit-exact dists) | **0.335** | **0.560** | **2,872.6** |
| 12.5%-Filtered Exact mmap (`collection_id == 0`) | 1.0000 (bit-exact) | 6.697 | 8.176 | 148.4 |
| 12.5%-Filtered SQ8 + rerank (`policy`) | 1.0000 (bit-exact) | 0.994 | 1.665 | 974.2 |
| 12.5%-Filtered SQ8 + rerank (`hot-scratch`, 1T zero-alloc) | 1.0000 (bit-exact) | **0.889** | **1.593** | **1,088.1** |

#### `100k × 768` Uniform (Worst-Case LLM-Scale, 293 MiB `.vec`) — 25 queries after 4 warmups

| Mode | Recall@10 vs Oracle | p50 (ms) | p99 (ms) | QPS |
|---|---:|---:|---:|---:|
| Unfiltered Exact mmap | 1.0000 (bit-exact) | 34.002 | 41.680 | 28.7 |
| Unfiltered SQ8 + rerank (`policy`, parallel) | 1.0000 (bit-exact) | **3.602** | **5.410** | **265.0** |
| Unfiltered SQ8 + rerank (`hot-scratch`, 1T zero-alloc) | 1.0000 (bit-exact) | 11.040 | 11.417 | 90.3 |
| 12.5%-Filtered Exact mmap (`collection_id == 0`) | 1.0000 (bit-exact) | 6.293 | 9.364 | 160.4 |
| 12.5%-Filtered SQ8 + rerank (`policy`) | 1.0000 (bit-exact) | **1.592** | **2.349** | **600.8** |
| 12.5%-Filtered SQ8 + rerank (`hot-scratch`, 1T zero-alloc) | 1.0000 (bit-exact) | 2.974 | 3.526 | 336.2 |

#### `100k × 768` Clustered Gaussian (LLM-Scale Embeddings, 293 MiB `.vec`) — 25 queries after 4 warmups

| Mode | Recall@10 vs Oracle | p50 (ms) | p99 (ms) | QPS |
|---|---:|---:|---:|---:|
| Unfiltered Exact mmap | 1.0000 (bit-exact) | 34.327 | 39.174 | 28.7 |
| Unfiltered SQ8 + rerank (`policy`, parallel) | 1.0000 (bit-exact) | **4.092** | **4.573** | **245.4** |
| Unfiltered SQ8 + rerank (`hot-scratch`, 1T zero-alloc) | 1.0000 (bit-exact) | 12.332 | 13.611 | 80.9 |
| 12.5%-Filtered Exact mmap (`collection_id == 0`) | 1.0000 (bit-exact) | 5.773 | 7.801 | 163.5 |
| 12.5%-Filtered SQ8 + rerank (`policy`) | 1.0000 (bit-exact) | **1.914** | **2.986** | **482.7** |
| 12.5%-Filtered SQ8 + rerank (`hot-scratch`, 1T zero-alloc) | 1.0000 (bit-exact) | 4.135 | 6.092 | 234.4 |

### 4.4 Live End-to-End HTTP/1.1 Benchmark (`bench_http.mjs`, `100k × 128` clustered, SQ8 `R=128`)

Measured over live loopback HTTP/1.1 including Node `fetch()`, JSON serialization/deserialization, and Axum routing (20 warmups, 200 sequential / 400 concurrent requests per workload):

| Endpoint & Concurrency | Reqs | Min (ms) | p50 (ms) | p95 (ms) | p99 (ms) | QPS |
|---|---:|---:|---:|---:|---:|---:|
| `GET /health` (1 client) | 200 | 0.588 | **0.841** | 1.270 | 2.461 | **1,101.9** |
| `GET /search?q=...` (1 client, hash-embed) | 200 | 1.676 | **2.164** | 4.126 | 5.565 | **409.1** |
| `POST /search` unfiltered (1 client, 128d vector) | 200 | 1.776 | **2.281** | 3.038 | 4.891 | **415.4** |
| `POST /search` 12.5%-filtered (1 client, `collection_id=0`) | 200 | 1.729 | **2.126** | 2.650 | 3.128 | **458.9** |
| `POST /search` unfiltered (4 concurrent clients) | 400 | 1.901 | 5.088 | 11.302 | 14.690 | **685.8** |
| `POST /search` 12.5%-filtered (4 concurrent clients) | 400 | 1.640 | 3.842 | 8.235 | 9.493 | **918.6** |

*Live HTTP server process memory (`/proc/<pid>/status`):*
- Before load test: `VmRSS = 3.46 MiB` (`RssAnon = 0.35 MiB`, `RssFile = 3.11 MiB`)
- After 1,600+ HTTP requests: `VmRSS = 68.55 MiB`, **`RssAnon = 1.60 MiB`**, `RssFile = 66.95 MiB` (read-only zero-copy OS page cache backing `.vec` + `RULQ1` SQ8).

---

## 5. PoC 1B — Browser Tabular Previewer External Tool (`poc/rulite/wasm-tabular-previewer/`)

### 5.1 Exact Commands Run

```bash
# Build rul-sqlite-wasm from pinned AIKitLLC/rul-sqlite @ 51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf
# (--target web, RUSTFLAGS="-C target-feature=+simd128", wasm-bindgen 0.2.130 --remove-name-section)
bash poc/rulite/wasm-tabular-previewer/build_wasm.sh

# Run automated exact-equality + manifest + size verification (156 checks)
cd poc/rulite/wasm-tabular-previewer
node test_previewer.mjs

# Run 30-iteration (after 5 warmups) WASM vs Plain-JS benchmark at 100k and 1M rows
node bench_previewer.mjs
```

### 5.2 WASM Binary Size Gate

| Metric | Measured | Budget (`rul-sqlite/wasm/check_size.py`) | Status |
|---|---:|---:|---|
| Raw `rul_sqlite_wasm_bg.wasm` | `370,547` bytes | `<= 419,000` bytes | **PASS** (48,453 B headroom) |
| `gzip -9` (`check_size.py`, `mtime=0`) | `124,265` bytes | `<= 133,000` bytes | **PASS** (8,735 B headroom) |
| `gzip -9` (Node `zlib.gzipSync`, `{ level: 9 }`) | `125,311` bytes | `<= 133,000` bytes | **PASS** (7,689 B headroom) |
| COOP / COEP / `SharedArrayBuffer` required? | **No** | No (`<iframe>` embeddable) | **PASS** |

### 5.3 Multi-Iteration WASM vs Plain-JS Benchmark (`bench_previewer.mjs`, 30 iters after 5 warmups, exact-equality verified)

#### 100,000 Rows (`load = 5.81 ms`, `pk_build = 7.68 ms`)

| Query | WASM p50 (ms) | WASM p99 (ms) | Plain JS p50 (ms) | Plain JS p99 (ms) | Speedup (WASM vs JS) | Chromium Live 100k |
|---|---:|---:|---:|---:|---:|---:|
| `Q1 SUM(amount)` | **0.059** | 0.195 | 0.333 | 0.535 | **5.64×** | 0.20 ms |
| `Q2 Filter pub_year >= 2020`* | 0.999 | 2.044 | **0.787** | 1.239 | 0.79× | 1.30 ms |
| `Q3 PK Range [25k, 37.5k)` (12.5%) | **0.009** | 0.110 | 0.519 | 0.756 | **57.67×** | 0.10 ms |
| `Q4 PK Point Lookup` | **0.001** | 0.008 | 0.110 | 0.255 | **110.0×** | — |
| `Q5 GROUP BY subject` (8 cats) | **0.210** | 0.433 | 0.838 | 0.968 | **3.99×** | 0.50 ms |
| `Q5 GROUP BY pub_year` (26 yrs) | **0.231** | 0.431 | 0.877 | 1.322 | **3.80×** | — |

#### 1,000,000 Rows (`load = 345.38 ms`, `pk_build = 354.65 ms`)

| Query | WASM p50 (ms) | WASM p99 (ms) | Plain JS p50 (ms) | Plain JS p99 (ms) | Speedup (WASM vs JS) |
|---|---:|---:|---:|---:|---:|
| `Q1 SUM(amount)` | **0.582** | 0.731 | 2.396 | 3.043 | **4.12×** |
| `Q2 Filter pub_year >= 2020`* | 8.945 | 10.657 | **6.479** | 8.806 | 0.72× |
| `Q3 PK Range [250k, 375k)` (12.5%) | **0.057** | 0.099 | 4.148 | 4.457 | **72.77×** |
| `Q4 PK Point Lookup` | **0.001** | 0.001 | 2.045 | 2.138 | **2,045×** |
| `Q5 GROUP BY subject` (8 cats) | **2.078** | 2.201 | 8.320 | 8.919 | **4.00×** |
| `Q5 GROUP BY pub_year` (26 yrs) | **2.085** | 2.152 | 8.752 | 9.171 | **4.20×** |

*\*Why `Q2 Filter pub_year >= 2020` is slower than plain JS (`0.72×–0.79×`):* `rul` has no single `CmpGe` opcode, so `rul-sqlite-wasm` composes `MaskOr(CmpGt, CmpEq)` AND executes two separate `rul` programs (one for `COUNT`, one for `SUM`) over the column, whereas V8 JIT fuses a single-pass compare+accumulate loop over `Float64Array`. All other analytical paths (`SUM`, `GROUP BY`, `PK Range`, `PK Point`) run **3.8× to 2,045× faster** in `rul-sqlite-wasm`.

---

## 6. Honest Trade-Offs & Upstream Observations

1. **Text query embedding placeholder (PoC 1A):**
   When a caller sends `GET /search?q=...` or text-only `POST /search` without a `vector`, `src/embed.rs` maps text via deterministic `splitmix64` signed feature hashing over tokens and character trigrams. This gives reproducible, dependency-free CI verification, **not** true semantic similarity across synonyms. A production deployment must swap `hash_embed_text` for a real dense embedding model (e.g., BGE, E5, Nomic, or hosted embedding endpoint) matching the model used to encode Dataverse dataset metadata.

2. **Read-only derived index vs. Solr ACL ownership (PoC 1A):**
   Consistent with Dataverse's `AbstractExternalSearchServiceBean`, `dataverse-rulite-search` holds a read-only derived snapshot index (`MmapCollection` + `RULQ1`/`RULH1` sidecars) and returns candidate `(PID, Distance)` pairs. Dataverse's Solr search service remains authoritative for access control, embargoes, draft visibility, and UI hydration. Because Solr filters unauthorized PIDs *after* the external service returns its top-`k`, production deployments should over-fetch `k` (or index only published public datasets) so restricted items do not shrink page sizes.

3. **Dataverse `search-services.rst` vs. `AbstractExternalSearchServiceBean.java` wire discrepancy (PoC 1A):**
   `doc/sphinx-guides/source/developers/search-services.rst` (line 102) states that external search services return a top-level JSON array `[{ "PID": ..., "Distance": ... }]`, whereas `src/main/java/edu/harvard/iq/dataverse/search/AbstractExternalSearchServiceBean.java` (lines 55–56) calls `responseObject.getJsonArray("results")` expecting `{ "results": [ ... ] }`. Furthermore, `GetExternalSearchServiceBean.java` (line 60) wraps all query parameters inside a single URL-encoded `?params=...` query parameter. Our PoC handles both: `/search` returns the bare JSON array by default (matching `search-services.rst` and `POC_BRIEF.md`), supports `?params=...` transparently, and emits `{ "results": [...] }` whenever `--dataverse-envelope`, `RULITE_DATAVERSE_ENVELOPE=1`, `?envelope=true`, or `"envelope": true` is enabled.

4. **JSON float round-trip precision (PoC 1A):**
   `serde_json`'s default float parser can introduce 1-ULP drift when parsing decimal JSON floats back into `f64`/`f32`. Enabling `serde_json`'s `float_roundtrip` feature eliminates this drift so HTTP JSON responses agree bit-for-bit with the in-process `f64` oracle.

5. **`f64` / no-`NULL` columnar limits & filter overhead in `rul-sqlite-wasm` (PoC 1B):**
   - `rul-sqlite-wasm` represents every column as a dense IEEE-754 `Float64Array` without a separate SQL `NULL` validity bitmap. Integers and integer-cent financial/count fields up to $2^{53}$ are bit-exact; missing numeric cells are encoded as `NaN` (propagating IEEE `NaN` in sums unless cleaned/filtered) and reported in the previewer's column summary.
   - `rul-sqlite-wasm` natively provides `count`, `sum`, `count_sum`, `filter_count_sum`, `range_count_sum`, `point`, and `group_by`; `MIN` and `MAX` are computed in JavaScript over the same typed `Float64Array`.
   - Composed `ge`/`le` filters currently run two compare masks × two `rul` programs (`COUNT` + `SUM`), making them slightly slower than a single-pass V8 `Float64Array` loop (`0.72×–0.79×`), while full `SUM`, `GROUP BY`, and PK-indexed range/point queries are `3.8×–2,045×` faster.
   - Categorical string columns are dictionary-encoded client-side into integer `f64` codes (`0..K-1`), making `GROUP BY` facets fast (`0.21 ms` @ 100k, `2.08 ms` @ 1M rows), while free-text regex/LIKE search is outside `rul-sqlite-wasm`'s scope.
   - All data stays in single-threaded browser tab memory (no COOP/COEP headers needed, so `<iframe>` embedding works everywhere), comfortably covering Dataverse tabular datasets up to a few hundred thousand rows; multi-gigabyte tables require server-side streaming/slicing.
