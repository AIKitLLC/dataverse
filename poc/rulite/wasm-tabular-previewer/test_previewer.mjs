/**
 * Automated Node.js verification & benchmark harness for PoC 1B
 * (`poc/rulite/wasm-tabular-previewer/`).
 *
 * Verifies:
 *   1. External tool manifests (`rulite-tabular-previewer.json`, `rulite-csv-previewer.json`)
 *   2. WebAssembly binary header & size budget (`raw <= 419,000`, `gzip -9 <= 133,000`)
 *   3. Exact equality vs independent plain-JS reference over:
 *      - Built-in `sample.tab`
 *      - RFC 4180 quoted CSV snippet
 *      - Deterministic 100,000-row Dataverse-style `.tab` fixture (splitmix64,
 *        integer-cent amounts, categorical strings, publication years, PK index)
 *
 * Run:
 *   node test_previewer.mjs
 */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

import init, { Engine } from "./pkg-web/rul_sqlite_wasm.js";
import { loadIntoEngine, parseTabularText, SUPPORTED_PREDS } from "./tabular.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const RAW_LIMIT = 419_000;
const GZIP_LIMIT = 133_000;
const RESERVED_AUTH_PARAMS = ["until", "user", "method", "token", "key", "signed"];

let checks = 0;
function check(label, got, want) {
  checks++;
  assert.strictEqual(got, want, `MISMATCH ${label}: got=${got}, want=${want}`);
}

// ---------------------------------------------------------------------------
// 1. Validate Dataverse External Tool manifests
// ---------------------------------------------------------------------------
function validateManifest(filename, expectedContentType) {
  const m = JSON.parse(readFileSync(join(HERE, filename), "utf8"));
  check(`${filename} scope`, m.scope, "file");
  check(`${filename} contentType`, m.contentType, expectedContentType);
  assert.ok(Array.isArray(m.types) && m.types.includes("preview") && m.types.includes("explore"));
  assert.ok(typeof m.displayName === "string" && m.displayName.length > 0);
  assert.ok(typeof m.toolUrl === "string" && m.toolUrl.startsWith("https://"));

  const qps = m.toolParameters?.queryParameters || [];
  const qpValues = qps.flatMap((obj) => Object.values(obj));
  assert.ok(qpValues.includes("{fileId}"), `${filename} must pass {fileId}`);
  assert.ok(qpValues.includes("{siteUrl}"), `${filename} must pass {siteUrl}`);

  assert.ok(Array.isArray(m.allowedApiCalls) && m.allowedApiCalls.length > 0);
  for (const call of m.allowedApiCalls) {
    assert.ok(typeof call.urlTemplate === "string" && call.urlTemplate.includes("{fileId}"));
    for (const forbidden of RESERVED_AUTH_PARAMS) {
      assert.ok(
        !call.urlTemplate.includes(`${forbidden}=`),
        `${filename} urlTemplate must not contain reserved param ${forbidden}`
      );
    }
  }
  console.log(`PASS manifest ${filename} (${expectedContentType})`);
}

validateManifest("rulite-tabular-previewer.json", "text/tab-separated-values");
validateManifest("rulite-csv-previewer.json", "text/csv");

// ---------------------------------------------------------------------------
// 2. Verify WASM binary magic and gzip -9 size budget
// ---------------------------------------------------------------------------
const wasmPath = join(HERE, "pkg-web", "rul_sqlite_wasm_bg.wasm");
const wasmBytes = readFileSync(wasmPath);
const magic = wasmBytes.subarray(0, 8);
assert.deepStrictEqual(
  Array.from(magic),
  [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00],
  "expected WebAssembly v1 module magic"
);
const gzipBytes = gzipSync(wasmBytes, { level: 9 });
console.log(
  `WASM size: raw=${wasmBytes.length}/${RAW_LIMIT} bytes, gzip -9=${gzipBytes.length}/${GZIP_LIMIT} bytes`
);
assert.ok(
  wasmBytes.length <= RAW_LIMIT,
  `raw WASM ${wasmBytes.length} exceeds ${RAW_LIMIT}`
);
assert.ok(
  gzipBytes.length <= GZIP_LIMIT,
  `gzip -9 WASM ${gzipBytes.length} exceeds ${GZIP_LIMIT}`
);
console.log("PASS WASM size budget");

await init({ module_or_path: wasmBytes });

// ---------------------------------------------------------------------------
// 3. Verify built-in sample.tab and RFC 4180 CSV parsing
// ---------------------------------------------------------------------------
{
  const sampleText = readFileSync(join(HERE, "sample.tab"), "utf8");
  const parsed = parseTabularText(sampleText, { filename: "sample.tab" });
  const handle = loadIntoEngine(Engine, parsed, "sample");
  check("sample.tab rowCount", parsed.rowCount, 24);
  check("sample.tab pkColIndex", parsed.pkColIndex, 0);

  // Independent JS sum over funding_cents (col 5)
  const lines = sampleText.trim().split("\n").slice(1);
  let refSum = 0;
  for (const l of lines) refSum += Number(l.split("\t")[5]);
  const summary = handle.summary(5);
  check("sample.tab COUNT", summary.count, 24);
  check("sample.tab SUM(funding_cents)", summary.sum, refSum);
  console.log(`PASS sample.tab (24 rows, SUM(funding_cents)=${refSum})`);
}

{
  const csv = [
    'id,title,category,amount_cents',
    '1,"Climate, Policy & Data",Earth Sciences,1500',
    '2,"Genomics ""Phase II""",Medicine,3200',
    '3,"Trade & Tariffs",Economics,2300',
    '4,"Ocean Temps",Earth Sciences,4500',
  ].join("\n");
  const parsed = parseTabularText(csv, { filename: "quoted.csv" });
  const handle = loadIntoEngine(Engine, parsed, "csv_test");
  check("csv rowCount", parsed.rowCount, 4);
  check("csv SUM(amount_cents)", handle.summary(3).sum, 11500);
  const g = handle.groupBy(2, 3);
  const earth = g.groups.find((x) => x.label === "Earth Sciences");
  check("csv GROUP BY Earth Sciences count", earth.count, 2);
  check("csv GROUP BY Earth Sciences sum", earth.sum, 6000);
  console.log("PASS RFC 4180 quoted CSV parse + dictionary GROUP BY");
}

// ---------------------------------------------------------------------------
// 4. Deterministic 100,000-row Dataverse-style .tab exact-equality & timings
// ---------------------------------------------------------------------------
const N = 100_000;
const SUBJECTS = [
  "Social Sciences",
  "Medicine & Health",
  "Earth Sciences",
  "Physics",
  "Economics",
  "Computer Science",
  "Agricultural Sciences",
  "Arts & Humanities",
];
const REGIONS = ["North America", "Europe", "Asia", "South America", "Africa"];

const MASK = (1n << 64n) - 1n;
let state = 0xd47a_5e75_0000_001bn;
function nextU64() {
  state = (state + 0x9e3779b97f4a7c15n) & MASK;
  let z = state;
  z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & MASK;
  z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & MASK;
  return z ^ (z >> 31n);
}

const tGen0 = performance.now();
const rowLines = new Array(N + 1);
rowLines[0] = "record_id\tpub_year\tsubject\tregion\tamount_cents";

// Independent plain-JS ground truth arrays
const refIds = new Float64Array(N);
const refYears = new Float64Array(N);
const refAmounts = new Float64Array(N);
const refSubjectNames = new Array(N);
const refRegionNames = new Array(N);

for (let i = 0; i < N; i++) {
  const id = i + 1;
  const year = 2000 + Number(nextU64() % 26n);
  const subj = SUBJECTS[Number(nextU64() % BigInt(SUBJECTS.length))];
  const reg = REGIONS[Number(nextU64() % BigInt(REGIONS.length))];
  // Integer-cent amounts in [100, 1000000] — exact in IEEE-754 f64 (sum <= 1e11 << 2^53)
  const cents = 100 + Number(nextU64() % 1_000_000n);

  refIds[i] = id;
  refYears[i] = year;
  refAmounts[i] = cents;
  refSubjectNames[i] = subj;
  refRegionNames[i] = reg;

  rowLines[i + 1] = `${id}\t${year}\t${subj}\t${reg}\t${cents}`;
}
const tabText = rowLines.join("\n");
const genMs = performance.now() - tGen0;

// Parse + load into rul-sqlite-wasm
const parsed = parseTabularText(tabText, { filename: "dataverse_100k.tab" });
const handle = loadIntoEngine(Engine, parsed, "dv100k");

check("100k rowCount", parsed.rowCount, N);
check("100k column count", parsed.columns.length, 5);
check("100k pkColIndex", parsed.pkColIndex, 0);
check("100k synthesizedPk", parsed.synthesizedPk, false);
check("100k subject dict size", parsed.columns[2].dictionary.length, SUBJECTS.length);
check("100k region dict size", parsed.columns[3].dictionary.length, REGIONS.length);

// Plain-JS reference helpers
function jsSummary(arr) {
  let sum = 0;
  let min = Infinity;
  let max = -Infinity;
  for (let i = 0; i < arr.length; i++) {
    const v = arr[i];
    sum += v;
    if (v < min) min = v;
    if (v > max) max = v;
  }
  return { count: arr.length, sum, min, max, avg: sum / arr.length };
}

function jsFilter(fArr, pred, thr, vArr) {
  let count = 0;
  let sum = 0;
  let min = Infinity;
  let max = -Infinity;
  for (let i = 0; i < fArr.length; i++) {
    const fv = fArr[i];
    const ok =
      pred === "gt"
        ? fv > thr
        : pred === "lt"
          ? fv < thr
          : pred === "eq"
            ? fv === thr
            : pred === "ge"
              ? fv >= thr
              : pred === "le"
                ? fv <= thr
                : fv !== thr;
    if (ok) {
      const vv = vArr[i];
      count++;
      sum += vv;
      if (vv < min) min = vv;
      if (vv > max) max = vv;
    }
  }
  return {
    count,
    sum,
    avg: count > 0 ? sum / count : Number.NaN,
    min: count > 0 ? min : Number.NaN,
    max: count > 0 ? max : Number.NaN,
  };
}

function jsGroupBy(labels, vArr) {
  const map = new Map();
  for (let i = 0; i < labels.length; i++) {
    const key = String(labels[i]);
    const entry = map.get(key) || { count: 0, sum: 0 };
    entry.count++;
    entry.sum += vArr[i];
    map.set(key, entry);
  }
  return map;
}

// 4a. Summary: COUNT, SUM, MIN, MAX, AVG
const refSumStats = jsSummary(refAmounts);
const gotSumStats = handle.summary(4);
check("100k COUNT", gotSumStats.count, refSumStats.count);
check("100k SUM(amount_cents)", gotSumStats.sum, refSumStats.sum);
check("100k MIN(amount_cents)", gotSumStats.min, refSumStats.min);
check("100k MAX(amount_cents)", gotSumStats.max, refSumStats.max);
check("100k AVG(amount_cents)", gotSumStats.avg, refSumStats.avg);
console.log(
  `PASS 100k summary: COUNT=${gotSumStats.count}, SUM=${gotSumStats.sum}, MIN=${gotSumStats.min}, MAX=${gotSumStats.max}, AVG=${gotSumStats.avg.toFixed(4)} (${gotSumStats.ms.toFixed(3)} ms)`
);

// 4b. All 6 filter predicates on same column (amount_cents) and cross column (pub_year -> amount_cents)
const filterTimings = {};
for (const pred of SUPPORTED_PREDS) {
  const thrAmt = 750_000;
  const refSame = jsFilter(refAmounts, pred, thrAmt, refAmounts);
  const gotSame = handle.filter(4, pred, thrAmt, 4);
  check(`100k filter same ${pred} count`, gotSame.count, refSame.count);
  check(`100k filter same ${pred} sum`, gotSame.sum, refSame.sum);
  check(`100k filter same ${pred} min`, gotSame.min, refSame.min);
  check(`100k filter same ${pred} max`, gotSame.max, refSame.max);

  const thrYr = 2020;
  const refCross = jsFilter(refYears, pred, thrYr, refAmounts);
  const gotCross = handle.filter(1, pred, thrYr, 4);
  check(`100k filter cross ${pred} count`, gotCross.count, refCross.count);
  check(`100k filter cross ${pred} sum`, gotCross.sum, refCross.sum);
  check(`100k filter cross ${pred} min`, gotCross.min, refCross.min);
  check(`100k filter cross ${pred} max`, gotCross.max, refCross.max);
  filterTimings[pred] = Number(gotCross.ms.toFixed(3));
}
console.log(`PASS 100k all 6 filter predicates (same-col & cross-col exact) timings_ms=${JSON.stringify(filterTimings)}`);

// 4c. PK index range_count_sum [25000, 37500) and point lookup
const LO = 25_000;
const HI = 37_500;
let refRangeCnt = 0;
let refRangeSum = 0;
for (let i = 0; i < N; i++) {
  if (refIds[i] >= LO && refIds[i] < HI) {
    refRangeCnt++;
    refRangeSum += refAmounts[i];
  }
}
const gotRange = handle.pkRange(LO, HI, 4);
check("100k PK range count", gotRange.count, refRangeCnt);
check("100k PK range sum", gotRange.sum, refRangeSum);

const pointId = 73_194;
const gotPoint = handle.pkPoint(pointId, 4);
check("100k PK point lookup", gotPoint.value, refAmounts[pointId - 1]);
const gotMissing = handle.pkPoint(N + 99, 4);
check("100k PK missing key is NaN", Number.isNaN(gotMissing.value), true);
console.log(
  `PASS 100k PK index: range [${LO},${HI}) count=${gotRange.count} sum=${gotRange.sum} (${gotRange.ms.toFixed(3)} ms) | point(${pointId})=${gotPoint.value} (${gotPoint.ms.toFixed(3)} ms)`
);

// 4d. GROUP BY facets on categorical strings (subject, region) & numeric (pub_year)
const refSubjGroups = jsGroupBy(refSubjectNames, refAmounts);
const gotSubjGroups = handle.groupBy(2, 4);
check("100k GROUP BY subject group count", gotSubjGroups.groups.length, refSubjGroups.size);
for (const g of gotSubjGroups.groups) {
  const ref = refSubjGroups.get(g.label);
  assert.ok(ref, `unexpected subject label ${g.label}`);
  check(`GROUP BY subject=${g.label} count`, g.count, ref.count);
  check(`GROUP BY subject=${g.label} sum`, g.sum, ref.sum);
}

const refRegGroups = jsGroupBy(refRegionNames, refAmounts);
const gotRegGroups = handle.groupBy(3, 4);
check("100k GROUP BY region group count", gotRegGroups.groups.length, refRegGroups.size);
for (const g of gotRegGroups.groups) {
  const ref = refRegGroups.get(g.label);
  assert.ok(ref, `unexpected region label ${g.label}`);
  check(`GROUP BY region=${g.label} count`, g.count, ref.count);
  check(`GROUP BY region=${g.label} sum`, g.sum, ref.sum);
}

const refYrGroups = jsGroupBy(refYears, refAmounts);
const gotYrGroups = handle.groupBy(1, 4);
check("100k GROUP BY pub_year group count", gotYrGroups.groups.length, refYrGroups.size);
for (const g of gotYrGroups.groups) {
  const ref = refYrGroups.get(g.label);
  assert.ok(ref, `unexpected pub_year label ${g.label}`);
  check(`GROUP BY pub_year=${g.label} count`, g.count, ref.count);
  check(`GROUP BY pub_year=${g.label} sum`, g.sum, ref.sum);
}
console.log(
  `PASS 100k GROUP BY facets exact: subject (${gotSubjGroups.groups.length} groups, ${gotSubjGroups.ms.toFixed(3)} ms), region (${gotRegGroups.groups.length} groups, ${gotRegGroups.ms.toFixed(3)} ms), pub_year (${gotYrGroups.groups.length} groups, ${gotYrGroups.ms.toFixed(3)} ms)`
);

const report = {
  rows: N,
  tab_bytes: Buffer.byteLength(tabText, "utf8"),
  wasm_raw_bytes: wasmBytes.length,
  wasm_gzip9_bytes: gzipBytes.length,
  checks_passed: checks,
  timings_ms: {
    fixture_gen: Number(genMs.toFixed(2)),
    parse_and_dict_encode: Number(parsed.parseMs.toFixed(2)),
    wasm_column_load: Number(handle.loadMs.toFixed(2)),
    pk_index_build: Number(handle.pkBuildMs.toFixed(2)),
    summary_count_sum: Number(gotSumStats.ms.toFixed(3)),
    filter_cross_col: filterTimings,
    pk_range_12_5pct: Number(gotRange.ms.toFixed(3)),
    pk_point_lookup: Number(gotPoint.ms.toFixed(3)),
    group_by_subject: Number(gotSubjGroups.ms.toFixed(3)),
    group_by_region: Number(gotRegGroups.ms.toFixed(3)),
    group_by_pub_year: Number(gotYrGroups.ms.toFixed(3)),
  },
};
console.log("\nSUMMARY_JSON " + JSON.stringify(report));
console.log(`\nALL ${checks} EXACT-EQUALITY & SIZE CHECKS PASSED`);
