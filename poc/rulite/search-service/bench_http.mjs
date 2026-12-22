/**
 * End-to-end live HTTP/1.1 benchmark against `dataverse-rulite-search`.
 *
 * Verifies exact response contracts (`GET /health`, `GET /search`,
 * `GET /search?params=...&envelope=true`, `POST /search` unfiltered &
 * 12.5%-filtered) before timing, then measures p50/p95/p99 latency and QPS
 * for both sequential (1-client) and concurrent (4-client) workloads.
 *
 * Usage:
 *   node bench_http.mjs --url http://127.0.0.1:8090 --dim 128 --reqs 200
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const args = process.argv.slice(2);
const arg = (flag, fallback) => {
  const i = args.indexOf(flag);
  return i >= 0 && i + 1 < args.length ? args[i + 1] : fallback;
};

const BASE_URL = arg("--url", "http://127.0.0.1:8090").replace(/\/+$/, "");
const DIM = Number(arg("--dim", "128"));
const REQS = Number(arg("--reqs", "200"));
const WARMUP = Number(arg("--warmup", "20"));
const SERVER_PID = arg("--pid", "");

function readProcMemMiB(pid) {
  if (!pid) return null;
  try {
    const status = readFileSync(`/proc/${pid}/status`, "utf8");
    const get = (k) => {
      const m = status.match(new RegExp(`^${k}:\\s+(\\d+)\\s+kB`, "m"));
      return m ? Number(m[1]) / 1024 : 0;
    };
    return {
      vm_rss_mib: Number(get("VmRSS").toFixed(2)),
      vm_hwm_mib: Number(get("VmHWM").toFixed(2)),
      rss_anon_mib: Number(get("RssAnon").toFixed(2)),
      rss_file_mib: Number(get("RssFile").toFixed(2)),
    };
  } catch {
    return null;
  }
}

function makeVector(seed, dim) {
  const MASK = (1n << 64n) - 1n;
  let state = BigInt(seed) & MASK;
  const out = new Array(dim);
  for (let i = 0; i < dim; i++) {
    state = (state + 0x9e3779b97f4a7c15n) & MASK;
    let z = state;
    z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & MASK;
    z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & MASK;
    const u = Number((z ^ (z >> 31n)) >> 40n) / (1 << 24);
    out[i] = Number((2 * u - 1).toFixed(6));
  }
  return out;
}

function stats(samplesMs, totalWallMs) {
  const sorted = [...samplesMs].sort((a, b) => a - b);
  const pct = (p) => sorted[Math.min(sorted.length - 1, Math.round((sorted.length - 1) * p))];
  return {
    n: samplesMs.length,
    min_ms: Number(sorted[0].toFixed(3)),
    p50_ms: Number(pct(0.5).toFixed(3)),
    p95_ms: Number(pct(0.95).toFixed(3)),
    p99_ms: Number(pct(0.99).toFixed(3)),
    max_ms: Number(sorted[sorted.length - 1].toFixed(3)),
    qps: Number((samplesMs.length / (totalWallMs / 1000)).toFixed(1)),
  };
}

function validateHits(hits, expectedLen) {
  assert.ok(Array.isArray(hits), "expected JSON array of hits");
  assert.strictEqual(hits.length, expectedLen);
  for (let i = 0; i < hits.length; i++) {
    assert.ok(hits[i].PID.startsWith("doi:10.7910/DVN/"));
    assert.ok(Number.isFinite(hits[i].Distance));
    if (i > 0) assert.ok(hits[i - 1].Distance <= hits[i].Distance);
  }
}

async function benchSequential(label, fn) {
  for (let i = 0; i < WARMUP; i++) await fn(i);
  const samples = new Array(REQS);
  const tWall0 = performance.now();
  for (let i = 0; i < REQS; i++) {
    const t0 = performance.now();
    await fn(i);
    samples[i] = performance.now() - t0;
  }
  const wallMs = performance.now() - tWall0;
  const s = stats(samples, wallMs);
  console.log(
    `${label.padEnd(40)} | p50=${s.p50_ms.toFixed(3).padStart(6)} ms | p95=${s.p95_ms.toFixed(3).padStart(6)} ms | p99=${s.p99_ms.toFixed(3).padStart(6)} ms | QPS=${s.qps.toFixed(1).padStart(7)}`
  );
  return s;
}

async function benchConcurrent(label, concurrency, reqsPerWorker, fn) {
  const samples = [];
  const tWall0 = performance.now();
  await Promise.all(
    Array.from({ length: concurrency }, (_, w) =>
      (async () => {
        for (let i = 0; i < reqsPerWorker; i++) {
          const t0 = performance.now();
          await fn(w * reqsPerWorker + i);
          samples.push(performance.now() - t0);
        }
      })()
    )
  );
  const wallMs = performance.now() - tWall0;
  const s = stats(samples, wallMs);
  console.log(
    `${label.padEnd(40)} | p50=${s.p50_ms.toFixed(3).padStart(6)} ms | p95=${s.p95_ms.toFixed(3).padStart(6)} ms | p99=${s.p99_ms.toFixed(3).padStart(6)} ms | QPS=${s.qps.toFixed(1).padStart(7)}`
  );
  return s;
}

const memBefore = readProcMemMiB(SERVER_PID);

// --- Contract verification gate BEFORE timing ---
const healthResp = await fetch(`${BASE_URL}/health`);
assert.strictEqual(healthResp.status, 200);
const health = await healthResp.json();
assert.strictEqual(health.status, "ok");
assert.strictEqual(health.mmap, true);
assert.strictEqual(health.ann_mapped, true);
console.log("HEALTH:", JSON.stringify(health));

const getResp = await fetch(`${BASE_URL}/search?q=climate+policy&per_page=10`);
assert.strictEqual(getResp.status, 200);
validateHits(await getResp.json(), 10);

const dvEnvResp = await fetch(
  `${BASE_URL}/search?params=q%3Dclimate%2Bpolicy%26per_page%3D10%26fq0%3Dcollection_id%3A0&envelope=true`
);
assert.strictEqual(dvEnvResp.status, 200);
const dvEnv = await dvEnvResp.json();
validateHits(dvEnv.results, 10);

const vectors = Array.from({ length: 32 }, (_, i) => makeVector(0xbeef0000 + i, DIM));
const postUnfBodies = vectors.map((v) => JSON.stringify({ vector: v, numResultsPerPage: 10 }));
const postFiltBodies = vectors.map((v) =>
  JSON.stringify({ vector: v, numResultsPerPage: 10, collection_id: 0 })
);

const pUnf = await fetch(`${BASE_URL}/search`, {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: postUnfBodies[0],
});
assert.strictEqual(pUnf.status, 200);
validateHits(await pUnf.json(), 10);

const pFilt = await fetch(`${BASE_URL}/search`, {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: postFiltBodies[0],
});
assert.strictEqual(pFilt.status, 200);
validateHits(await pFilt.json(), 10);
console.log("PASS live HTTP contract gate (health, GET, GET ?params+envelope, POST unfiltered & 12.5%-filtered)\n");

// --- Timing benchmarks ---
const results = {};
results.get_health = await benchSequential("GET /health (1T)", async () => {
  const r = await fetch(`${BASE_URL}/health`);
  assert.strictEqual(r.status, 200);
  await r.text();
});

results.get_search_text = await benchSequential("GET /search?q=... (1T)", async (i) => {
  const r = await fetch(`${BASE_URL}/search?q=dataset+topic+${i % 16}&per_page=10`);
  assert.strictEqual(r.status, 200);
  await r.text();
});

results.post_unfiltered_1t = await benchSequential("POST /search unfiltered (1T)", async (i) => {
  const r = await fetch(`${BASE_URL}/search`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: postUnfBodies[i % postUnfBodies.length],
  });
  assert.strictEqual(r.status, 200);
  await r.text();
});

results.post_filtered_1t = await benchSequential("POST /search 12.5%-filtered (1T)", async (i) => {
  const r = await fetch(`${BASE_URL}/search`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: postFiltBodies[i % postFiltBodies.length],
  });
  assert.strictEqual(r.status, 200);
  await r.text();
});

results.post_unfiltered_4c = await benchConcurrent(
  "POST /search unfiltered (4 clients)",
  4,
  Math.ceil(REQS / 2),
  async (i) => {
    const r = await fetch(`${BASE_URL}/search`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: postUnfBodies[i % postUnfBodies.length],
    });
    assert.strictEqual(r.status, 200);
    await r.text();
  }
);

results.post_filtered_4c = await benchConcurrent(
  "POST /search 12.5%-filtered (4 clients)",
  4,
  Math.ceil(REQS / 2),
  async (i) => {
    const r = await fetch(`${BASE_URL}/search`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: postFiltBodies[i % postFiltBodies.length],
    });
    assert.strictEqual(r.status, 200);
    await r.text();
  }
);

const memAfter = readProcMemMiB(SERVER_PID);
console.log("\nHTTP_BENCH_JSON " + JSON.stringify({ health, memBefore, memAfter, results }));
