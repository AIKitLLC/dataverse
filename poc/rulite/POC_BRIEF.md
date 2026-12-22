# PoC Brief: `rul-sqlite` Integration for Harvard Dataverse

**Target fork:** `AIKitLLC/dataverse` (branch `poc/rulite-search-and-wasm-previewer`, forked from `IQSS/dataverse` `develop`)
**Pinned `rul-sqlite` rev:** `https://github.com/AIKitLLC/rul-sqlite` @ `51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf` (v0.3.0)
**Pinned Rust toolchain:** `1.100.1` (with `wasm32-unknown-unknown` target + `wasm-bindgen-cli 0.2.130`)

## Hard Guardrails

- **Do NOT modify Dataverse's Java/Payara/PostgreSQL core.** Both PoCs live strictly under `poc/rulite/`.
- **Do NOT push to or open PRs against upstream `IQSS/dataverse`.** Only commit/push on `AIKitLLC/dataverse`.
- **No secrets or tokens** committed anywhere.
- **Exact-equality before timing** (following `rul-sqlite`'s benchmarking discipline): verify every query against a reference oracle before recording latencies, and record host specs (`uname -a`, CPU, RAM), exact versions, commands, and honest caveats in `poc/rulite/RESULTS.md`.
- **Keep `0 unsafe`** in PoC Rust code where practical (`rulite-index` and `rulite-vec` themselves use `0 unsafe`).

---

## PoC 1A — External Semantic / Hybrid Search Service (`poc/rulite/search-service/`)

Implements Dataverse's official configurable external search HTTP contract documented in `doc/sphinx-guides/source/developers/search-services.rst` (`GetExternalSearchServiceBean` and `PostExternalSearchServiceBean`):

- **Endpoints:**
  - `GET /search?q=<query>&...` (for `GetExternalSearchServiceBean`)
  - `POST /search` (JSON body with Dataverse query parameters plus optional metadata pre-filters such as `collection_id`, `pub_year_min`, `pub_year_max`, `subject_id`)
  - `GET /health` returning JSON `{ "status": "ok", "rows": ..., "dim": ..., "mmap": true, "cold_load_ms": ..., "rul_sqlite_rev": "51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf" }`
- **Response schema (exact Dataverse contract):**
  JSON array ordered smallest distance first:
  ```json
  [
    { "PID": "doi:10.7910/DVN/000001", "Distance": 0.012345 },
    { "PID": "doi:10.7910/DVN/000002", "Distance": 0.023456 }
  ]
  ```
  (Solr in Dataverse handles access control and UI formatting after receiving PIDs + distances.)
- **Engine:**
  - Use `rulite-vec` (`MmapCollection` + persisted `RULQ1` SQ8 sidecar, plus optional `RULH1` HNSW sidecar, with exact `f64` rerank) pinned via git dependency to `AIKitLLC/rul-sqlite` rev `51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf`.
  - Use lightweight Rust HTTP (e.g. `axum` or `tiny_http`/`tokio` — keep deps minimal).
- **Deterministic dataset & verification:**
  - Generator using `splitmix64` creating 100,000 synthetic Dataverse dataset metadata records:
    - `PID` format `doi:10.7910/DVN/<6-digits>`
    - Metadata filter columns (`collection_id`, `subject_id`, `pub_year`) encoded as `f64`
    - Vectors: `128`-dim (and optionally `768`-dim) in both uniform worst-case and clustered Gaussian distributions
  - Note: for deterministic text-to-vector queries without needing a GPU/LLM in CI, support both raw `vector` queries in POST JSON and a documented deterministic hash-embed fallback when only `q` text is sent (clearly labeled as PoC placeholder for a real embedding model).
- **Tests & Benchmarks:**
  - HTTP integration test exercising `GET /health`, `GET /search`, and `POST /search` (unfiltered and pre-filtered) and validating exact JSON schema (`PID`, `Distance`, ascending sort).
  - Benchmark binary (`RUSTFLAGS="-C target-cpu=native" cargo run --release --bin bench`):
    - Assert `recall@10 == 1.0000` (and bit-exact `f64` distance order) for SQ8 + exact rerank vs exact brute-force oracle.
    - Measure: index build/persist ms, cold mmap reopen ms, unfiltered p50/p99 latency & QPS, 12.5%-filtered p50/p99 latency & QPS, and RSS / dirty heap growth.
- **Deployment artifacts:**
  - `poc/rulite/search-service/Dockerfile` (multi-stage static/minimal image)
  - `poc/rulite/search-service/README.md` with exact `asadmin` / Dataverse settings API `curl` commands for `:PostExternalSearchUrl`, `:PostExternalSearchName`, `:GetExternalSearchUrl`, `:GetExternalSearchName`.

---

## PoC 1B — Browser Tabular Previewer External Tool (`poc/rulite/wasm-tabular-previewer/`)

Implements a zero-backend Dataverse External Tool conforming to `doc/sphinx-guides/source/api/external-tools.rst`:

- **Manifests:**
  - `rulite-tabular-previewer.json`: `scope: "file"`, `types: ["preview", "explore"]`, `contentType: "text/tab-separated-values"`, using `{fileId}`, `{siteUrl}`, and `allowedApiCalls`.
  - `rulite-csv-previewer.json`: variant for `contentType: "text/csv"`.
- **Static Previewer (`index.html`, `app.js`, `sample.tab`):**
  - Loads `rul-sqlite-wasm` built from `AIKitLLC/rul-sqlite` @ `51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf` (`wasm/build.sh` `--target web`, **no COOP/COEP headers or `SharedArrayBuffer` required**, so it embeds cleanly inside Dataverse file-page `<iframe>`s).
  - Parses `.tab` / `.csv` into `Float64Array` columns (with dictionary encoding for categorical string columns), builds a PK index, and exposes instant client-side `COUNT`, `SUM`, `MIN`, `MAX`, `AVG`, numeric filter (`gt/lt/eq/ge/le/ne`), and `GROUP BY` facets.
  - Supports `?fileId=...&siteUrl=...` Dataverse API fetch callback (with CORS notice per `external-tools.rst`) plus a local file upload / built-in sample fallback for standalone testing.
- **Verification:**
  - Automated Node.js test `test_previewer.mjs` verifying exact equality vs a plain-JS reference over a deterministic Dataverse-style `.tab` fixture (say 100k rows with integer-cent amounts and categories).
  - Verify gzip level-9 WASM binary size is `<= 133,000` bytes (matching `rul-sqlite`'s `wasm/check_size.py` budget).

---

## Deliverables

1. Working code + tests for both `poc/rulite/search-service/` and `poc/rulite/wasm-tabular-previewer/`.
2. `poc/rulite/RESULTS.md` recording:
   - Host hardware, OS, `rustc --version`, `wasm-bindgen --version`, `rul-sqlite` commit SHA
   - Exact build/test/bench commands executed and their outputs
   - Exact-equality & recall gates (pass/fail)
   - Honest trade-offs (e.g., text query placeholder vs real embedding model, read-only derived index vs Solr ACL ownership, `f64`/no-`NULL` tabular limits in `rul-sqlite-wasm`).
3. Commit and push cleanly to `AIKitLLC/dataverse` branch `poc/rulite-search-and-wasm-previewer`.
