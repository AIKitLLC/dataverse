# `rul-sqlite` × Harvard Dataverse PoC Results

This document records the reproducible environment, exact verification commands, exact-equality / recall / WASM size gates, benchmark measurements, and honest engineering trade-offs for **PoC 1A** (`poc/rulite/search-service/`) and **PoC 1B** (`poc/rulite/wasm-tabular-previewer/`).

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
| PoC 1A Recall & Exactness (`100k × 128` uniform) | `recall@10 == 1.0000` & bit-exact `f64` order vs brute-force oracle (unfiltered & 12.5%-filtered) | **PASS** | Exact mmap bit-exact; SQ8+rerank (`R=128`) `recall@10 = 1.0000` bit-exact (10/10 gate queries, both unfiltered & filtered); zero-alloc hot paths bit-exact |
| PoC 1A Recall & Exactness (`100k × 128` clustered) | `recall@10 == 1.0000` & bit-exact `f64` order vs brute-force oracle (unfiltered & 12.5%-filtered) | **PASS** | Exact mmap bit-exact; SQ8+rerank (`R=128`) `recall@10 = 1.0000` bit-exact; optional `RULH1` HNSW `recall@10 = 1.0000` with bit-exact `f64` distances |
| PoC 1A Recall & Exactness (`100k × 768` clustered) | `recall@10 == 1.0000` & bit-exact `f64` order vs brute-force oracle (unfiltered & 12.5%-filtered) | **PASS** | Exact mmap bit-exact; SQ8+rerank (`R=128`) `recall@10 = 1.0000` bit-exact (5/5 gate queries, both unfiltered & filtered) |
| PoC 1B External Tool Manifests | `rulite-tabular-previewer.json` (`text/tab-separated-values`) & `rulite-csv-previewer.json` (`text/csv`) | **PASS** | Validated `scope="file"`, `types=["preview","explore"]`, `{fileId}`, `{siteUrl}`, `allowedApiCalls` with no reserved auth params |
| PoC 1B WASM Size Budget | `raw <= 419,000 B`, `gzip -9 <= 133,000 B` | **PASS** | `raw = 370,547 B`, `gzip -9 = 124,265 B` (`rul-sqlite/wasm/check_size.py`, `mtime=0`; `125,311 B` via Node `zlib.gzipSync`) |
| PoC 1B 100k-row Tabular Exactness | `node test_previewer.mjs` vs independent plain-JS reference | **PASS** | **156 / 156** exact-equality checks passed (`COUNT`, `SUM`, `MIN`, `MAX`, `AVG`, all 6 filter predicates same-col & cross-col, PK range & point, dictionary-decoded `GROUP BY`, `sample.tab`, RFC 4180 CSV) |

---

## 3. PoC 1A — External Semantic / Hybrid Search Service (`poc/rulite/search-service/`)

### 3.1 Exact Commands Run

```bash
cd poc/rulite/search-service

# Lint + HTTP integration suite
cargo clippy --all-targets -- -D warnings
cargo test -- --nocapture

# Build + persist + gate + benchmark: 100k x 128 uniform & clustered (+ RULH1 HNSW on clustered)
RUSTFLAGS="-C target-cpu=native" cargo run --release --bin bench -- \
  --rows 100000 --dim 128 --dist both --hnsw --queries 50 --gate-queries 10 --rerank-k 128

# Isolated fresh-process cold mmap reopen & RSS measurement (100k x 128 uniform, SQ8 only)
RUSTFLAGS="-C target-cpu=native" cargo run --release --bin bench -- \
  --rows 100000 --dim 128 --dist uniform --cold-only --queries 50 --gate-queries 10 --rerank-k 128

# Isolated fresh-process cold mmap reopen & RSS measurement (100k x 128 clustered, SQ8 + RULH1 HNSW)
RUSTFLAGS="-C target-cpu=native" cargo run --release --bin bench -- \
  --rows 100000 --dim 128 --dist clustered --hnsw --cold-only --queries 50 --gate-queries 10 --rerank-k 128

# Build + persist + gate + benchmark: 100k x 768 clustered (SQ8)
RUSTFLAGS="-C target-cpu=native" cargo run --release --bin bench -- \
  --rows 100000 --dim 768 --dist clustered --queries 25 --gate-queries 5 --rerank-k 128

# Isolated fresh-process cold mmap reopen & RSS measurement (100k x 768 clustered, SQ8 only)
RUSTFLAGS="-C target-cpu=native" cargo run --release --bin bench -- \
  --rows 100000 --dim 768 --dist clustered --cold-only --queries 25 --gate-queries 5 --rerank-k 128
```

### 3.2 Index Build, Persist, & Cold Reopen Telemetry (`Metric::Cosine`, 100,000 datasets)

| Workload | Raw `.vec` | Ingest + Flush | `RULQ1` SQ8 Persist (`disk`) | `RULH1` HNSW Persist (`disk` / `ram`) | Cold Reopen (fresh process) | Cold-Open Heap Delta (`RssAnon` / `Private_Dirty`) | Bench-Loop Heap Delta (`RssAnon` / `Private_Dirty`) |
|---|---:|---:|---:|---:|---:|---:|---:|
| `100k × 128` uniform (SQ8) | 48.83 MiB | 356.77 ms | 97.83 ms (12.22 MiB) | — | **0.255 ms** | 0.16 → 0.19 MiB / 0.16 → 0.19 MiB | **+0.00 KiB / +0.00 KiB** (`VmRSS=69.92 MiB`, `RssAnon=3.62 MiB`) |
| `100k × 128` clustered (SQ8 + HNSW) | 48.83 MiB | 795.96 ms | 117.27 ms (12.22 MiB) | 11,490.08 ms (13.32 MiB / 13.95 MiB) | **51.808 ms** (36.20 ms warm FS) | 0.16 → 14.29 MiB / 0.77 → 15.60 MiB | **+0.00 KiB / +0.00 KiB** (`VmRSS=82.47 MiB`, `RssAnon=16.16 MiB`) |
| `100k × 768` clustered (SQ8) | 292.97 MiB | 4,058.38 ms | 892.50 ms (73.25 MiB) | — | **0.476 ms** | 0.16 → 0.18 MiB / 0.16 → 0.19 MiB | **+0.00 KiB / +0.00 KiB** (`VmRSS=372.54 MiB`, `RssAnon=1.05 MiB`) |

*Data shape probe diagnostics (automatic in `rulite-vec`):*
- `100k × 128` uniform: `regime: UniformHighDim`, `cluster_contrast: 1.138`, `est_lid: 51.30`
- `100k × 128` clustered: `regime: Clustered`, `cluster_contrast: 2.599`, `est_lid: 1.70`
- `100k × 768` clustered: `regime: Clustered`, `cluster_contrast: 2.545`, `est_lid: 1.66`

### 3.3 Query Latency & Throughput (Isolated Cold-Reopen Runs, `top-10`, `rerank_k = 128`)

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

#### `100k × 768` Clustered Gaussian (LLM-Scale Embeddings, 293 MiB `.vec`) — 25 queries after 4 warmups

| Mode | Recall@10 vs Oracle | p50 (ms) | p99 (ms) | QPS |
|---|---:|---:|---:|---:|
| Unfiltered Exact mmap | 1.0000 (bit-exact) | 34.327 | 39.174 | 28.7 |
| Unfiltered SQ8 + rerank (`policy`, parallel) | 1.0000 (bit-exact) | **4.092** | **4.573** | **245.4** |
| Unfiltered SQ8 + rerank (`hot-scratch`, 1T zero-alloc) | 1.0000 (bit-exact) | 12.332 | 13.611 | 80.9 |
| 12.5%-Filtered Exact mmap (`collection_id == 0`) | 1.0000 (bit-exact) | 5.773 | 7.801 | 163.5 |
| 12.5%-Filtered SQ8 + rerank (`policy`) | 1.0000 (bit-exact) | **1.914** | **2.986** | **482.7** |
| 12.5%-Filtered SQ8 + rerank (`hot-scratch`, 1T zero-alloc) | 1.0000 (bit-exact) | 4.135 | 6.092 | 234.4 |

*Note on `policy` vs `hot-scratch`:* `search_with_policy` parallelizes full SQ8 scans across all 4 vCPUs (yielding `8.5×` speedup over exact mmap at 768d), while `search_hot_with_scratch` / `search_hot_filtered_with_scratch` run strictly single-threaded with zero per-query allocations (excelling on 12.5%-filtered 128d where skipping thread coordination and mask allocations cuts p50 to `0.889 ms` / `1,088 QPS`).

---

## 4. PoC 1B — Browser Tabular Previewer External Tool (`poc/rulite/wasm-tabular-previewer/`)

### 4.1 Exact Commands Run

```bash
# Build rul-sqlite-wasm from pinned AIKitLLC/rul-sqlite @ 51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf
# (--target web, RUSTFLAGS="-C target-feature=+simd128", wasm-bindgen 0.2.130 --remove-name-section)
bash poc/rulite/wasm-tabular-previewer/build_wasm.sh

# Verify manifests, WASM gzip-9 budget, sample.tab, quoted CSV, and 100k-row exact equality
cd poc/rulite/wasm-tabular-previewer
node test_previewer.mjs
```

### 4.2 WASM Binary Size Gate

| Metric | Measured | Budget (`rul-sqlite/wasm/check_size.py`) | Status |
|---|---:|---:|---|
| Raw `rul_sqlite_wasm_bg.wasm` | `370,547` bytes | `<= 419,000` bytes | **PASS** (48,453 B headroom) |
| `gzip -9` (`check_size.py`, `mtime=0`) | `124,265` bytes | `<= 133,000` bytes | **PASS** (8,735 B headroom) |
| `gzip -9` (Node `zlib.gzipSync`, `{ level: 9 }`) | `125,311` bytes | `<= 133,000` bytes | **PASS** (7,689 B headroom) |
| COOP / COEP / `SharedArrayBuffer` required? | **No** | No (`<iframe>` embeddable) | **PASS** |

### 4.3 100,000-Row Dataverse `.tab` Verification & Timings (`test_previewer.mjs`, Node v22.23.5)

Fixture: 100,000 rows × 5 columns (`record_id`, `pub_year`, `subject` [8 categories], `region` [5 categories], `amount_cents` [integer cents in `[100, 1000099]`]), `4,265,907` bytes UTF-8 `.tab`.

| Operation | Exactness vs Plain-JS Reference | Measured Time (ms) |
|---|---|---:|
| Parse `.tab` + categorical dictionary encode | Exact (`100,000` rows, 8 subjects, 5 regions) | 312.67 |
| Load 5 × 100k `Float64Array` columns into WASM | Exact (`row_count == 100000`) | 4.15 |
| Build PK index on `record_id` | Exact | 4.69 |
| `COUNT(*)`, `SUM(amount_cents)`, `MIN`, `MAX`, `AVG` | Exact (`SUM = 49,949,273,373`) | **0.226** |
| Numeric filter `pub_year (gt\|lt\|eq\|ge\|le\|ne) 2020` → `COUNT`/`SUM` | Exact across all 6 predicates (same-col & cross-col) | **1.133 – 1.830** |
| PK range `[25000, 37500)` (12.5% = 12,500 rows) | Exact (`SUM = 6,213,103,736`) | **0.356** |
| PK point lookup `record_id == 73194` (+ absent key → `NaN`) | Exact (`592,196` / `NaN`) | **0.224** |
| `GROUP BY subject` (8 dictionary-encoded string groups) | Exact (all 8 labels, counts, sums) | **2.905** |
| `GROUP BY region` (5 dictionary-encoded string groups) | Exact (all 5 labels, counts, sums) | **2.253** |
| `GROUP BY pub_year` (26 numeric groups) | Exact (all 26 keys, counts, sums) | **3.747** |

---

## 5. Honest Trade-Offs & Upstream Observations

1. **Text query embedding placeholder (PoC 1A):**
   When a caller sends `GET /search?q=...` or text-only `POST /search` without a `vector`, `src/embed.rs` maps text via deterministic `splitmix64` signed feature hashing over tokens and character trigrams. This gives reproducible, dependency-free CI verification, **not** true semantic similarity across synonyms. A production deployment must swap `hash_embed_text` for a real dense embedding model (e.g., BGE, E5, Nomic, or hosted embedding endpoint) matching the model used to encode Dataverse dataset metadata.

2. **Read-only derived index vs. Solr ACL ownership (PoC 1A):**
   Consistent with Dataverse's `AbstractExternalSearchServiceBean`, `dataverse-rulite-search` holds a read-only derived snapshot index (`MmapCollection` + `RULQ1`/`RULH1` sidecars) and returns candidate `(PID, Distance)` pairs. Dataverse's Solr search service remains authoritative for access control, embargoes, draft visibility, and UI hydration. Because Solr filters unauthorized PIDs *after* the external service returns its top-`k`, production deployments should over-fetch `k` (or keep public/published datasets in the derived index) so restricted items do not shrink page sizes.

3. **Dataverse `search-services.rst` vs. `AbstractExternalSearchServiceBean.java` wire discrepancy (PoC 1A):**
   `doc/sphinx-guides/source/developers/search-services.rst` (line 102) states that external search services return a top-level JSON array `[{ "PID": ..., "Distance": ... }]`, whereas `src/main/java/edu/harvard/iq/dataverse/search/AbstractExternalSearchServiceBean.java` (lines 55–56) calls `responseObject.getJsonArray("results")` expecting `{ "results": [ ... ] }`. Furthermore, `GetExternalSearchServiceBean.java` (line 60) wraps all query parameters inside a single URL-encoded `?params=...` query parameter. Our PoC handles both: `/search` returns the bare JSON array by default (matching `search-services.rst` and `POC_BRIEF.md`), supports `?params=...` transparently, and emits `{ "results": [...] }` whenever `--dataverse-envelope`, `RULITE_DATAVERSE_ENVELOPE=1`, `?envelope=true`, or `"envelope": true` is enabled.

4. **JSON float round-trip precision (PoC 1A):**
   `serde_json`'s default float parser can introduce 1-ULP drift when parsing decimal JSON floats back into `f64`/`f32`. Enabling `serde_json`'s `float_roundtrip` feature eliminates this drift so HTTP JSON responses agree bit-for-bit with the in-process `f64` oracle.

5. **`f64` / no-`NULL` columnar limits in `rul-sqlite-wasm` (PoC 1B):**
   - `rul-sqlite-wasm` represents every column as a dense IEEE-754 `Float64Array` without a separate SQL `NULL` validity bitmap. Integers and integer-cent financial/count fields up to $2^{53}$ are bit-exact; missing numeric cells are encoded as `NaN` (propagating IEEE `NaN` in sums unless cleaned/filtered) and reported in the previewer's column summary.
   - `rul-sqlite-wasm` natively provides `count`, `sum`, `count_sum`, `filter_count_sum`, `range_count_sum`, `point`, and `group_by`; `MIN` and `MAX` are computed in JavaScript over the same typed `Float64Array`.
   - Categorical string columns are dictionary-encoded client-side into integer `f64` codes (`0..K-1`), making `GROUP BY` facets fast (`2.3–2.9 ms` at 100k rows), while free-text regex/LIKE search is outside `rul-sqlite-wasm`'s scope.
   - All data stays in single-threaded browser tab memory (no COOP/COEP headers needed, so `<iframe>` embedding works everywhere), which comfortably covers typical Dataverse tabular datasets up to a few hundred thousand rows; multi-gigabyte tables require server-side streaming/slicing.
