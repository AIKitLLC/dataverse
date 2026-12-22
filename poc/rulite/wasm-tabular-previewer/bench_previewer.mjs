/**
 * Careful multi-iteration benchmark for PoC 1B (`rul-sqlite-wasm` vs plain JS
 * typed-array reference) across 100,000 and 1,000,000 rows.
 *
 * Follows exact-equality-before-timing discipline: every query is asserted
 * bit-for-bit identical against the plain-JS reference before recording 30
 * timed iterations (after 5 warmups) for p50 / p95 / p99 and speedup ratio.
 *
 * Run:
 *   node bench_previewer.mjs
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import init, { Engine } from "./pkg-web/rul_sqlite_wasm.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const wasmBytes = readFileSync(join(HERE, "pkg-web", "rul_sqlite_wasm_bg.wasm"));
await init({ module_or_path: wasmBytes });

const WARMUP = 5;
const ITERS = 30;

function stats(samples) {
  const s = [...samples].sort((a, b) => a - b);
  const pct = (p) => s[Math.min(s.length - 1, Math.round((s.length - 1) * p))];
  return {
    p50_ms: Number(pct(0.5).toFixed(3)),
    p95_ms: Number(pct(0.95).toFixed(3)),
    p99_ms: Number(pct(0.99).toFixed(3)),
    min_ms: Number(s[0].toFixed(3)),
  };
}

function timeLoop(fn) {
  for (let i = 0; i < WARMUP; i++) fn();
  const samples = new Array(ITERS);
  for (let i = 0; i < ITERS; i++) {
    const t0 = performance.now();
    fn();
    samples[i] = performance.now() - t0;
  }
  return stats(samples);
}

function generateColumns(N) {
  const MASK = (1n << 64n) - 1n;
  let state = 0xd47a_5e75_0000_001bn;
  function nextU64() {
    state = (state + 0x9e3779b97f4a7c15n) & MASK;
    let z = state;
    z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & MASK;
    z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & MASK;
    return z ^ (z >> 31n);
  }
  const id = new Float64Array(N);
  const pubYear = new Float64Array(N);
  const subject = new Float64Array(N);
  const region = new Float64Array(N);
  const amount = new Float64Array(N);
  for (let i = 0; i < N; i++) {
    id[i] = i + 1;
    pubYear[i] = 2000 + Number(nextU64() % 26n);
    subject[i] = Number(nextU64() % 8n);
    region[i] = Number(nextU64() % 5n);
    amount[i] = 100 + Number(nextU64() % 1_000_000n);
  }
  return { id, pubYear, subject, region, amount };
}

function runScale(N) {
  console.log(`\n=== PoC 1B Benchmark: N=${N.toLocaleString("en-US")} rows (warmup=${WARMUP}, iters=${ITERS}) ===`);
  const { id, pubYear, subject, region, amount } = generateColumns(N);

  const engine = new Engine();
  engine.create_table("dv");
  const tLoad0 = performance.now();
  engine.add_column("dv", id);
  engine.add_column("dv", pubYear);
  engine.add_column("dv", subject);
  engine.add_column("dv", region);
  engine.add_column("dv", amount);
  const loadMs = Number((performance.now() - tLoad0).toFixed(2));

  const tPk0 = performance.now();
  engine.build_pk_index("dv", 0);
  const pkBuildMs = Number((performance.now() - tPk0).toFixed(2));

  const LO = Math.floor(N * 0.25);
  const HI = Math.floor(N * 0.375);
  const POINT_ID = Math.floor(N * 0.73194);

  // Plain-JS typed-array functions (no string/object overhead where avoidable)
  const jsSum = () => {
    let s = 0;
    for (let i = 0; i < N; i++) s += amount[i];
    return s;
  };
  const jsFilterGe = () => {
    let c = 0;
    let s = 0;
    for (let i = 0; i < N; i++) {
      if (pubYear[i] >= 2020) {
        c++;
        s += amount[i];
      }
    }
    return [c, s];
  };
  const jsRangeScan = () => {
    let c = 0;
    let s = 0;
    for (let i = 0; i < N; i++) {
      const k = id[i];
      if (k >= LO && k < HI) {
        c++;
        s += amount[i];
      }
    }
    return [c, s];
  };
  const jsPointScan = () => {
    for (let i = 0; i < N; i++) {
      if (id[i] === POINT_ID) return amount[i];
    }
    return Number.NaN;
  };
  const jsGroupBy = (gCol, kMax) => {
    const counts = new Float64Array(kMax);
    const sums = new Float64Array(kMax);
    for (let i = 0; i < N; i++) {
      const g = gCol[i];
      counts[g]++;
      sums[g] += amount[i];
    }
    return { counts, sums };
  };
  const jsGroupByYear = () => {
    const counts = new Float64Array(26);
    const sums = new Float64Array(26);
    for (let i = 0; i < N; i++) {
      const g = pubYear[i] - 2000;
      counts[g]++;
      sums[g] += amount[i];
    }
    return { counts, sums };
  };

  // --- Exact-equality gate BEFORE timing ---
  assert.strictEqual(engine.sum("dv", 4), jsSum(), "Q1 SUM mismatch");
  const wFilt = engine.filter_count_sum("dv", 1, "ge", 2020, 4);
  const jFilt = jsFilterGe();
  assert.strictEqual(wFilt[0], jFilt[0], "Q2 filter count mismatch");
  assert.strictEqual(wFilt[1], jFilt[1], "Q2 filter sum mismatch");

  const wRange = engine.range_count_sum("dv", LO, HI, 4);
  const jRange = jsRangeScan();
  assert.strictEqual(wRange[0], jRange[0], "Q3 range count mismatch");
  assert.strictEqual(wRange[1], jRange[1], "Q3 range sum mismatch");

  assert.strictEqual(engine.point("dv", POINT_ID, 4), jsPointScan(), "Q4 point mismatch");

  const wGrpS = engine.group_by("dv", 2, 4);
  const jGrpS = jsGroupBy(subject, 8);
  for (let g = 0; g < 8; g++) {
    assert.strictEqual(wGrpS.keys[g], g);
    assert.strictEqual(wGrpS.counts[g], jGrpS.counts[g]);
    assert.strictEqual(wGrpS.sums[g], jGrpS.sums[g]);
  }
  const wGrpY = engine.group_by("dv", 1, 4);
  const jGrpY = jsGroupByYear();
  for (let g = 0; g < 26; g++) {
    assert.strictEqual(wGrpY.keys[g], 2000 + g);
    assert.strictEqual(wGrpY.counts[g], jGrpY.counts[g]);
    assert.strictEqual(wGrpY.sums[g], jGrpY.sums[g]);
  }
  console.log("PASS exact-equality gate (WASM === plain JS on all 6 queries)");

  const cases = [
    ["Q1 SUM(amount)", () => engine.sum("dv", 4), jsSum],
    ["Q2 Filter pub_year>=2020", () => engine.filter_count_sum("dv", 1, "ge", 2020, 4), jsFilterGe],
    ["Q3 PK Range 12.5%", () => engine.range_count_sum("dv", LO, HI, 4), jsRangeScan],
    ["Q4 PK Point lookup", () => engine.point("dv", POINT_ID, 4), jsPointScan],
    ["Q5 GROUP BY subject (8)", () => engine.group_by("dv", 2, 4), () => jsGroupBy(subject, 8)],
    ["Q5 GROUP BY pub_year (26)", () => engine.group_by("dv", 1, 4), jsGroupByYear],
  ];

  const rows = [];
  for (const [name, wasmFn, jsFn] of cases) {
    const w = timeLoop(wasmFn);
    const j = timeLoop(jsFn);
    const speedup = Number((j.p50_ms / Math.max(w.p50_ms, 0.0005)).toFixed(2));
    console.log(
      `${name.padEnd(28)} | WASM p50=${w.p50_ms.toFixed(3).padStart(6)} ms (p99=${w.p99_ms.toFixed(3).padStart(6)}) | JS p50=${j.p50_ms.toFixed(3).padStart(6)} ms (p99=${j.p99_ms.toFixed(3).padStart(6)}) | ${speedup}x`
    );
    rows.push({ name, wasm: w, js: j, speedup });
  }
  return { rows_n: N, load_ms: loadMs, pk_build_ms: pkBuildMs, queries: rows };
}

const out = [runScale(100_000), runScale(1_000_000)];
console.log("\nWASM_BENCH_JSON " + JSON.stringify(out));
