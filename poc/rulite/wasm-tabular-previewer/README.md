# PoC 1B: Browser Tabular Previewer External Tool (`rul-sqlite-wasm`)

A zero-backend Harvard Dataverse External Tool conforming to `doc/sphinx-guides/source/api/external-tools.rst`, powered by `rul-sqlite-wasm` compiled from [`AIKitLLC/rul-sqlite`](https://github.com/AIKitLLC/rul-sqlite) @ `51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf` (v0.3.0).

## Key Properties

- **No backend server required:** serves as pure static files (`index.html`, `app.js`, `tabular.js`, `pkg-web/`).
- **No COOP/COEP headers or `SharedArrayBuffer` required:** single-threaded `wasm-bindgen --target web` module with `+simd128` embeds cleanly inside Dataverse file-page `<iframe>`s without cross-origin isolation headers.
- **Small WASM footprint:** `rul_sqlite_wasm_bg.wasm` stays well under `rul-sqlite`'s `133,000`-byte `gzip -9` budget.
- **Client-side analytics:** parses `.tab` (TSV) and `.csv` into `Float64Array` columns with deterministic dictionary encoding for categorical string columns, builds a PK index, and exposes `COUNT`, `SUM`, `AVG`, `MIN`, `MAX`, numeric filtering (`gt|lt|eq|ge|le|ne`), PK `range_count_sum` / `point` lookups, and `GROUP BY` facets.

## Files

| File | Purpose |
|---|---|
| `rulite-tabular-previewer.json` | Dataverse External Tool manifest for `text/tab-separated-values` (`scope: "file"`, `types: ["preview", "explore"]`) |
| `rulite-csv-previewer.json` | Dataverse External Tool manifest variant for `text/csv` |
| `index.html` / `app.js` / `tabular.js` | Static previewer UI, Dataverse API callback loader (`?callback=...` and `?fileId=...&siteUrl=...`), local file upload, and `sample.tab` fallback |
| `pkg-web/` | Built `rul-sqlite-wasm` `--target web` bundle (`rul_sqlite_wasm.js`, `rul_sqlite_wasm_bg.wasm`) |
| `build_wasm.sh` | Reproducible build script from pinned `AIKitLLC/rul-sqlite` rev + size-budget check |
| `sample.tab` | Built-in 24-row Dataverse-style sample fixture for standalone previewing |
| `test_previewer.mjs` | Automated Node.js exact-equality + 100k-row benchmark + manifest + WASM size test |

## Registering with Harvard Dataverse

1. Host the contents of `poc/rulite/wasm-tabular-previewer/` on any static web server / CDN (HTTPS) and update `toolUrl` in `rulite-tabular-previewer.json` / `rulite-csv-previewer.json` to point to that URL.
2. Enable CORS in Dataverse for the static origin (per `doc/sphinx-guides/source/api/external-tools.rst` / `dataverse.cors`).
3. Register the manifests via the Dataverse Admin API:

```bash
curl -X POST -H 'Content-type: application/json' \
  --upload-file rulite-tabular-previewer.json \
  http://localhost:8080/api/admin/externalTools

curl -X POST -H 'Content-type: application/json' \
  --upload-file rulite-csv-previewer.json \
  http://localhost:8080/api/admin/externalTools
```

## Standalone Local Testing & Verification

```bash
# Run automated Node.js verification (manifests, gzip-9 <= 133,000 B, 100k-row exact equality)
node test_previewer.mjs

# Serve locally to open in a browser
python3 -m http.server 8091
# Open http://localhost:8091/index.html
```

## Honest Limits

- **`f64` / no-`NULL` columnar model:** `rul-sqlite-wasm` executes all aggregations over IEEE-754 `Float64Array`s without a SQL `NULL` bitmap. Integer-cent amounts and integer counts up to $2^{53}$ are exact; missing numeric cells are represented as `NaN` (and reported in the column summary), and high-precision >53-bit integers or arbitrary-text search are outside `rul-sqlite-wasm`'s scope.
- **MIN/MAX computation:** `rul-sqlite-wasm` exposes `count`, `sum`, `count_sum`, `filter_count_sum`, `range_count_sum`, `point`, and `group_by`; `MIN` and `MAX` are computed via a single linear pass over the same `Float64Array` in JavaScript.
- **Single-threaded in-memory execution:** entire file text and typed columns live in browser tab memory; well suited for typical Dataverse tabular files up to hundreds of thousands of rows, not multi-gigabyte tables.
