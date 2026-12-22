/**
 * PoC 1B — Browser Tabular Previewer External Tool for Harvard Dataverse.
 *
 * Loads `rul-sqlite-wasm` (`--target web`, zero COOP/COEP or SharedArrayBuffer
 * required), parses `.tab` / `.csv` into `Float64Array` columns with
 * dictionary encoding for categorical string columns, builds a PK index, and
 * provides instant client-side COUNT, SUM, MIN, MAX, AVG, numeric filter
 * (`gt|lt|eq|ge|le|ne`), PK point/range lookup, and `GROUP BY` facets.
 *
 * Supports:
 *   1. Dataverse Signed-URL callback (`?callback=<base64>`) per external-tools.rst
 *   2. Dataverse direct API fetch (`?fileId=<id>&siteUrl=<url>`)
 *   3. Local file picker / drag-and-drop (`.tab`, `.tsv`, `.csv`)
 *   4. Built-in `sample.tab` fallback for standalone testing
 */

import init, { Engine } from "./pkg-web/rul_sqlite_wasm.js";
import { loadIntoEngine, parseTabularText } from "./tabular.js";

const $ = (id) => document.getElementById(id);

const els = {
  statusBadge: $("statusBadge"),
  sourceLabel: $("sourceLabel"),
  corsNotice: $("corsNotice"),
  fileInput: $("fileInput"),
  loadSampleBtn: $("loadSampleBtn"),
  metricsGrid: $("metricsGrid"),
  valColSelect: $("valColSelect"),
  filterColSelect: $("filterColSelect"),
  filterPredSelect: $("filterPredSelect"),
  filterThrInput: $("filterThrInput"),
  runFilterBtn: $("runFilterBtn"),
  filterOut: $("filterOut"),
  pkLoInput: $("pkLoInput"),
  pkHiInput: $("pkHiInput"),
  runRangeBtn: $("runRangeBtn"),
  pkPointInput: $("pkPointInput"),
  runPointBtn: $("runPointBtn"),
  pkOut: $("pkOut"),
  groupColSelect: $("groupColSelect"),
  groupValSelect: $("groupValSelect"),
  runGroupBtn: $("runGroupBtn"),
  groupMeta: $("groupMeta"),
  groupTableBody: $("groupTableBody"),
  schemaTableBody: $("schemaTableBody"),
  previewHead: $("previewHead"),
  previewBody: $("previewBody"),
  errorBanner: $("errorBanner"),
};

let activeHandle = null;

function setStatus(text, ok = true) {
  els.statusBadge.textContent = text;
  els.statusBadge.className = ok ? "badge ok" : "badge err";
}

function showError(msg) {
  els.errorBanner.textContent = msg;
  els.errorBanner.hidden = !msg;
}

function fmtNum(v) {
  if (typeof v !== "number" || Number.isNaN(v)) return "NaN";
  if (Number.isInteger(v)) return v.toLocaleString("en-US");
  return v.toLocaleString("en-US", { maximumFractionDigits: 4 });
}

function escapeHtml(s) {
  return String(s)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function populateSelectors(parsed) {
  const numericCols = parsed.columns.filter((c) => c.kind === "numeric");
  const allCols = parsed.columns;

  const fillSelect = (sel, cols, preferIdx) => {
    sel.innerHTML = "";
    for (const c of cols) {
      const opt = document.createElement("option");
      opt.value = String(c.index);
      opt.textContent =
        c.kind === "categorical"
          ? `${c.name} (cat: ${c.dictionary.length})`
          : `${c.name} (f64)`;
      sel.appendChild(opt);
    }
    if (preferIdx !== undefined && cols.some((c) => c.index === preferIdx)) {
      sel.value = String(preferIdx);
    }
  };

  // Prefer a non-PK numeric column for value aggregates if available
  const defaultVal =
    numericCols.find((c) => c.index !== parsed.pkColIndex)?.index ??
    numericCols[0]?.index ??
    0;
  // Prefer a categorical column for GROUP BY if available
  const defaultGroup =
    allCols.find((c) => c.kind === "categorical")?.index ??
    allCols[0]?.index ??
    0;

  fillSelect(els.valColSelect, numericCols.length ? numericCols : allCols, defaultVal);
  fillSelect(els.filterColSelect, allCols, defaultVal);
  fillSelect(els.groupColSelect, allCols, defaultGroup);
  fillSelect(els.groupValSelect, numericCols.length ? numericCols : allCols, defaultVal);

  const fCol = parsed.columns[Number(els.filterColSelect.value)];
  if (fCol && Number.isFinite(fCol.min) && Number.isFinite(fCol.max)) {
    const mid = Math.round((fCol.min + fCol.max) / 2);
    els.filterThrInput.value = String(mid);
  }
  const pkCol = parsed.columns[parsed.pkColIndex];
  if (pkCol && Number.isFinite(pkCol.min) && Number.isFinite(pkCol.max)) {
    els.pkLoInput.value = String(pkCol.min);
    els.pkHiInput.value = String(Math.min(pkCol.max + 1, pkCol.min + 10));
    els.pkPointInput.value = String(pkCol.min);
  }
}

function renderSummary() {
  if (!activeHandle) return;
  const valCol = Number(els.valColSelect.value);
  const s = activeHandle.summary(valCol);
  const col = activeHandle.parsed.columns[valCol];
  const pkCol = activeHandle.parsed.columns[activeHandle.parsed.pkColIndex];

  els.metricsGrid.innerHTML = `
    <div class="metric"><div class="k">COUNT(*)</div><div class="v">${fmtNum(s.count)}</div><div class="s">WASM ${s.ms.toFixed(2)} ms</div></div>
    <div class="metric"><div class="k">SUM(${escapeHtml(col.name)})</div><div class="v">${fmtNum(s.sum)}</div><div class="s">rul Tier-2 f64</div></div>
    <div class="metric"><div class="k">AVG</div><div class="v">${fmtNum(s.avg)}</div><div class="s">SUM / COUNT</div></div>
    <div class="metric"><div class="k">MIN / MAX</div><div class="v">${fmtNum(s.min)} / ${fmtNum(s.max)}</div><div class="s">nulls: ${col.nullCount}</div></div>
    <div class="metric"><div class="k">PK Index (${escapeHtml(pkCol.name)})</div><div class="v">${activeHandle.pkBuildMs.toFixed(2)} ms</div><div class="s">parse ${activeHandle.parsed.parseMs.toFixed(1)} ms · load ${activeHandle.loadMs.toFixed(1)} ms</div></div>
  `;
}

function renderFilter() {
  if (!activeHandle) return;
  const filterCol = Number(els.filterColSelect.value);
  const valCol = Number(els.valColSelect.value);
  const pred = els.filterPredSelect.value;
  const thr = Number(els.filterThrInput.value);
  if (!Number.isFinite(thr)) {
    els.filterOut.textContent = "Enter a finite numeric threshold.";
    return;
  }
  const r = activeHandle.filter(filterCol, pred, thr, valCol);
  const fName = activeHandle.parsed.columns[filterCol].name;
  const vName = activeHandle.parsed.columns[valCol].name;
  els.filterOut.textContent =
    `WHERE ${fName} ${pred.toUpperCase()} ${thr}  →  ` +
    `COUNT=${fmtNum(r.count)} | SUM(${vName})=${fmtNum(r.sum)} | ` +
    `AVG=${fmtNum(r.avg)} | MIN=${fmtNum(r.min)} | MAX=${fmtNum(r.max)} ` +
    `(${r.ms.toFixed(3)} ms WASM)`;
}

function renderPkRange() {
  if (!activeHandle) return;
  const valCol = Number(els.valColSelect.value);
  const lo = Number(els.pkLoInput.value);
  const hi = Number(els.pkHiInput.value);
  const r = activeHandle.pkRange(lo, hi, valCol);
  const pkName = activeHandle.parsed.columns[activeHandle.parsed.pkColIndex].name;
  const vName = activeHandle.parsed.columns[valCol].name;
  els.pkOut.textContent =
    `RANGE ${lo} <= ${pkName} < ${hi}  →  COUNT=${fmtNum(r.count)} | ` +
    `SUM(${vName})=${fmtNum(r.sum)} | AVG=${fmtNum(r.avg)} (${r.ms.toFixed(3)} ms PK index)`;
}

function renderPkPoint() {
  if (!activeHandle) return;
  const valCol = Number(els.valColSelect.value);
  const key = Number(els.pkPointInput.value);
  const r = activeHandle.pkPoint(key, valCol);
  const pkName = activeHandle.parsed.columns[activeHandle.parsed.pkColIndex].name;
  const vName = activeHandle.parsed.columns[valCol].name;
  els.pkOut.textContent =
    `POINT ${pkName} == ${key}  →  ${vName}=${Number.isNaN(r.value) ? "NOT FOUND (NaN)" : fmtNum(r.value)} ` +
    `(${r.ms.toFixed(3)} ms PK index)`;
}

function renderGroupBy() {
  if (!activeHandle) return;
  const gCol = Number(els.groupColSelect.value);
  const vCol = Number(els.groupValSelect.value);
  const res = activeHandle.groupBy(gCol, vCol);
  const totalCount = activeHandle.parsed.rowCount || 1;
  const sorted = [...res.groups].sort((a, b) => b.sum - a.sum);
  els.groupMeta.textContent = `${sorted.length} groups in ${res.ms.toFixed(3)} ms (rul-sqlite-wasm single-pass group_by)`;

  const maxRows = 50;
  els.groupTableBody.innerHTML = sorted
    .slice(0, maxRows)
    .map((g) => {
      const pct = ((g.count / totalCount) * 100).toFixed(1);
      return `<tr>
        <td>${escapeHtml(g.label)}</td>
        <td class="num">${fmtNum(g.count)} (${pct}%)</td>
        <td class="num">${fmtNum(g.sum)}</td>
        <td class="num">${fmtNum(g.avg)}</td>
        <td><div class="bar-wrap"><div class="bar" style="width:${pct}%"></div></div></td>
      </tr>`;
    })
    .join("");
}

function renderSchemaAndPreview(parsed) {
  els.schemaTableBody.innerHTML = parsed.columns
    .map((c) => {
      const role = c.index === parsed.pkColIndex ? "PK" : "";
      const detail =
        c.kind === "categorical"
          ? `dictionary (${c.dictionary.length} unique)`
          : `f64 [${fmtNum(c.min)}, ${fmtNum(c.max)}], nulls=${c.nullCount}`;
      return `<tr>
        <td>${c.index}</td>
        <td><strong>${escapeHtml(c.name)}</strong> ${role ? '<span class="tag">PK</span>' : ""}</td>
        <td>${c.kind}</td>
        <td>${escapeHtml(detail)}</td>
      </tr>`;
    })
    .join("");

  const origCols = parsed.synthesizedPk
    ? parsed.columns.slice(0, -1)
    : parsed.columns;
  els.previewHead.innerHTML = `<tr>${origCols
    .map((c) => `<th>${escapeHtml(c.name)}</th>`)
    .join("")}</tr>`;
  els.previewBody.innerHTML = parsed.previewRows
    .slice(0, 25)
    .map(
      (row) =>
        `<tr>${row.map((cell) => `<td>${escapeHtml(cell)}</td>`).join("")}</tr>`
    )
    .join("");
}

function ingestText(text, label, filename) {
  showError("");
  const parsed = parseTabularText(text, { filename });
  activeHandle = loadIntoEngine(Engine, parsed, "dataset");
  els.sourceLabel.textContent = `${label} · ${fmtNum(parsed.rowCount)} rows × ${parsed.columns.length} cols (${parsed.delimiter === "\t" ? "TSV" : "CSV"})`;
  populateSelectors(parsed);
  renderSchemaAndPreview(parsed);
  renderSummary();
  renderFilter();
  renderGroupBy();
  setStatus("WASM ready (no COOP/COEP)", true);
}

/**
 * Resolve Dataverse External Tool launch URL parameters:
 * - Signed-URL GET callback (`?callback=<base64>`) per external-tools.rst
 * - Direct `?fileId=<id>&siteUrl=<url>` public file fetch
 */
async function tryLoadFromDataverseParams() {
  const qs = new URLSearchParams(window.location.search);
  const callbackB64 = qs.get("callback");
  const fileId = qs.get("fileId") || qs.get("fileid");
  const siteUrl = qs.get("siteUrl");

  if (!callbackB64 && !(fileId && siteUrl)) {
    return false;
  }

  els.corsNotice.hidden = false;
  let fetchUrl = null;
  let label = `Dataverse fileId=${fileId || "callback"}`;

  if (callbackB64) {
    setStatus("Fetching Dataverse signed callback…", true);
    const decodedUrl = atob(callbackB64);
    const cbResp = await fetch(decodedUrl);
    if (!cbResp.ok) {
      throw new Error(`Callback fetch failed (${cbResp.status}). Check Dataverse CORS settings.`);
    }
    const cbJson = await cbResp.json();
    const calls = cbJson?.data?.allowedApiCalls || cbJson?.allowedApiCalls || [];
    const dataCall = calls.find((c) => c.name === "retrieveDataFile") || calls[0];
    if (!dataCall?.signedUrl) {
      throw new Error("Signed callback payload did not include retrieveDataFile.signedUrl");
    }
    fetchUrl = dataCall.signedUrl;
    label = `Dataverse signed file (${fileId || "callback"})`;
  } else {
    const cleanSite = siteUrl.replace(/\/+$/, "");
    fetchUrl = `${cleanSite}/api/v1/access/datafile/${encodeURIComponent(fileId)}`;
    label = `Dataverse ${cleanSite} (fileId=${fileId})`;
  }

  setStatus("Downloading tabular datafile…", true);
  const resp = await fetch(fetchUrl);
  if (!resp.ok) {
    throw new Error(
      `Dataverse API returned HTTP ${resp.status} for ${fetchUrl}. Verify CORS (dataverse.cors) and file permissions.`
    );
  }
  const contentType = resp.headers.get("content-type") || "";
  const filename = contentType.includes("csv") ? "datafile.csv" : "datafile.tab";
  const text = await resp.text();
  ingestText(text, label, filename);
  return true;
}

async function loadBuiltInSample() {
  setStatus("Loading sample.tab…", true);
  const resp = await fetch("./sample.tab");
  if (!resp.ok) throw new Error(`Failed to fetch sample.tab (${resp.status})`);
  const text = await resp.text();
  ingestText(text, "Built-in sample.tab", "sample.tab");
}

async function main() {
  try {
    setStatus("Initializing rul-sqlite-wasm…", true);
    await init();

    els.valColSelect.addEventListener("change", () => {
      renderSummary();
      renderFilter();
    });
    els.runFilterBtn.addEventListener("click", renderFilter);
    els.runRangeBtn.addEventListener("click", renderPkRange);
    els.runPointBtn.addEventListener("click", renderPkPoint);
    els.runGroupBtn.addEventListener("click", renderGroupBy);
    els.groupColSelect.addEventListener("change", renderGroupBy);
    els.groupValSelect.addEventListener("change", renderGroupBy);
    els.loadSampleBtn.addEventListener("click", () => {
      loadBuiltInSample().catch((e) => {
        showError(String(e));
        setStatus("Load failed", false);
      });
    });
    els.fileInput.addEventListener("change", async (ev) => {
      const file = ev.target.files?.[0];
      if (!file) return;
      try {
        setStatus(`Parsing ${file.name}…`, true);
        const text = await file.text();
        ingestText(text, `Local file: ${file.name}`, file.name);
      } catch (e) {
        showError(String(e));
        setStatus("Parse error", false);
      }
    });

    const loadedRemote = await tryLoadFromDataverseParams().catch((e) => {
      showError(
        `${e.message} Falling back to built-in sample.tab. ` +
          `(For Dataverse integration, enable CORS via dataverse.cors per doc/sphinx-guides/source/api/external-tools.rst.)`
      );
      return false;
    });
    if (!loadedRemote) {
      await loadBuiltInSample();
    }
  } catch (e) {
    showError(`Initialization error: ${e.message || e}`);
    setStatus("Error", false);
  }
}

main();
