# PoC 1A: Dataverse External Semantic / Hybrid Search Service (`rulite-vec`)

A zero-`unsafe` Rust HTTP sidecar implementing Harvard Dataverse's official configurable external search contract (`doc/sphinx-guides/source/developers/search-services.rst`), backed by [`rulite-vec`](https://github.com/AIKitLLC/rul-sqlite) (`51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf`, v0.3.0) with zero-copy `MmapCollection`, persisted `RULQ1` SQ8 quantized sidecar, optional `RULH1` HNSW sidecar, and exact `f64` reranking.

## Endpoints

| Method & Path | Purpose |
|---|---|
| `GET /health` | Returns `{ "status": "ok", "rows": ..., "dim": ..., "mmap": true, "cold_load_ms": ..., "rul_sqlite_rev": "51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf", "ann_mapped": true, "hnsw_loaded": false }` |
| `GET /search?q=<query>&...` | Supports direct query parameters (`q`, `per_page`/`k`, `start`, `collection_id`, `subject_id`, `pub_year_min`, `pub_year_max`, `fq0=...`) and `GetExternalSearchServiceBean`'s URL-encoded `?params=...` convention |
| `POST /search` | Accepts Dataverse `PostExternalSearchServiceBean` JSON (`query`, `filterQueries`, `numResultsPerPage`, `paginationStart`, etc.) plus direct `vector`, `collection_id`, `subject_id`, `pub_year_min`, `pub_year_max` fields |

### Response Schema & Dataverse Wire Note

By default, `/search` returns the bare JSON array ordered smallest distance first, matching `doc/sphinx-guides/source/developers/search-services.rst` and `poc/rulite/POC_BRIEF.md`:

```json
[
  { "PID": "doi:10.7910/DVN/000001", "Distance": 0.012345 },
  { "PID": "doi:10.7910/DVN/000002", "Distance": 0.023456 }
]
```

> **Note on `AbstractExternalSearchServiceBean.java`:** Inspecting Dataverse's Java implementation (`src/main/java/edu/harvard/iq/dataverse/search/AbstractExternalSearchServiceBean.java`, lines 55-56) shows that Payara's built-in `postProcessResponse` actually parses a wrapper object `{ "results": [ { "PID": ..., "Distance": ... } ] }` rather than a top-level array. Pass `--dataverse-envelope` (or set `RULITE_DATAVERSE_ENVELOPE=1`, or add `?envelope=true` / `"envelope": true` per request) when connecting directly to Dataverse's stock `GetExternalSearchServiceBean` / `PostExternalSearchServiceBean` JARs.

## Running Locally

```bash
# Run HTTP integration tests (verifies GET /health, GET /search, POST /search, exact oracle)
cargo test

# Run exact-equality + recall@10 == 1.0000 gate & benchmarks (100k x 128 uniform & clustered)
RUSTFLAGS="-C target-cpu=native" cargo run --release --bin bench

# Optional: include 768-dim and persisted RULH1 HNSW sidecar
RUSTFLAGS="-C target-cpu=native" cargo run --release --bin bench -- --dim 768 --dist clustered --hnsw

# Start the HTTP service (builds synthetic 100k x 128 store on first run)
cargo run --release --bin dataverse-rulite-search -- \
  --bind 0.0.0.0:8090 \
  --data-dir /tmp/dataverse-rulite-index \
  --rows 100000 \
  --dim 128 \
  --dist clustered
```

## Wiring Into Harvard Dataverse (No Core Code Changes)

1. **Build the stock external search JARs** from the Dataverse repository root:

```bash
mvn clean package -DskipTests=true -Pexternal-search-get -Pexternal-search-post
mkdir -p /var/lib/dataverse/searchServices
cp target/ext-search-*.jar /var/lib/dataverse/searchServices/
```

2. **Configure Payara JVM options** using `asadmin` (restart Payara afterward):

```bash
# Point Dataverse at the directory containing the external search service JARs
/usr/local/payara6/bin/asadmin create-jvm-options \
  "-Ddataverse.search.services.directory=/var/lib/dataverse/searchServices"

# Optional: set default search service (keep "solr" to allow opt-in via ?search_service=...)
/usr/local/payara6/bin/asadmin create-jvm-options \
  "-Ddataverse.search.default-service=solr"
```

3. **Register the `rulite-vec` sidecar URLs** via the Dataverse Admin Settings API:

```bash
DATAVERSE_URL="http://localhost:8080"
RULITE_URL="http://localhost:8090/search?envelope=true"

# POST external search service (PostExternalSearchServiceBean)
curl -X PUT -d "${RULITE_URL}" \
  "${DATAVERSE_URL}/api/admin/settings/:PostExternalSearchUrl"
curl -X PUT -d "Rulite Semantic Search (POST)" \
  "${DATAVERSE_URL}/api/admin/settings/:PostExternalSearchName"

# GET external search service (GetExternalSearchServiceBean)
curl -X PUT -d "${RULITE_URL}" \
  "${DATAVERSE_URL}/api/admin/settings/:GetExternalSearchUrl"
curl -X PUT -d "Rulite Semantic Search (GET)" \
  "${DATAVERSE_URL}/api/admin/settings/:GetExternalSearchName"
```

4. **Verify discovery & search** through Dataverse:

```bash
curl "${DATAVERSE_URL}/api/search/services"
curl "${DATAVERSE_URL}/api/search?q=climate+policy&search_service=postExternalSearch"
curl "${DATAVERSE_URL}/api/search?q=climate+policy&search_service=getExternalSearch"
```

## Docker

```bash
docker build -t dataverse-rulite-search .
docker run --rm -p 8090:8090 -e RULITE_DATAVERSE_ENVELOPE=1 dataverse-rulite-search
```

## Caveats

- **Text query embedding placeholder:** When only `q`/`query` text is sent (no raw `vector`), the service uses a deterministic `splitmix64` signed feature-hash embedder (`src/embed.rs`) so CI and offline tests are reproducible without a GPU or LLM API. Production deployments should replace `hash_embed_text` with a real dense text encoder matching the indexed corpus embeddings.
- **Access control ownership:** Consistent with Dataverse's `AbstractExternalSearchServiceBean` design, this service maintains a read-only derived vector+metadata index and returns candidate `(PID, Distance)` pairs; Dataverse's Solr layer remains the source of truth for permissions, drafts/embargoes, and UI result hydration.
