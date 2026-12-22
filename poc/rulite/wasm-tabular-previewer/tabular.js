/**
 * Shared tabular (.tab / .csv) parser, categorical dictionary encoder, and
 * `rul-sqlite-wasm` analytics wrapper used by both the browser previewer
 * (`app.js`) and the automated Node.js verification suite (`test_previewer.mjs`).
 *
 * No COOP/COEP headers or SharedArrayBuffer required.
 */

export const SUPPORTED_PREDS = ["gt", "lt", "eq", "ge", "le", "ne"];

/**
 * Detect delimiter from filename or header line.
 * @param {string} text
 * @param {string} [filename]
 * @returns {"\t" | ","}
 */
export function detectDelimiter(text, filename = "") {
  const lower = filename.toLowerCase();
  if (lower.endsWith(".tab") || lower.endsWith(".tsv")) return "\t";
  if (lower.endsWith(".csv")) return ",";
  const nl = text.indexOf("\n");
  const header = nl === -1 ? text : text.slice(0, nl);
  const tabs = (header.match(/\t/g) || []).length;
  const commas = (header.match(/,/g) || []).length;
  return tabs >= commas ? "\t" : ",";
}

/**
 * Parse a single CSV line honoring RFC 4180 double-quoted fields.
 * @param {string} line
 * @returns {string[]}
 */
function splitCsvLine(line) {
  const fields = [];
  let cur = "";
  let inQuotes = false;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (inQuotes) {
      if (ch === '"') {
        if (i + 1 < line.length && line[i + 1] === '"') {
          cur += '"';
          i++;
        } else {
          inQuotes = false;
        }
      } else {
        cur += ch;
      }
    } else if (ch === '"') {
      inQuotes = true;
    } else if (ch === ",") {
      fields.push(cur);
      cur = "";
    } else {
      cur += ch;
    }
  }
  fields.push(cur);
  return fields;
}

/**
 * Check whether a string represents a finite number (rejecting empty/whitespace).
 * @param {string} raw
 * @returns {number} NaN if non-numeric
 */
function parseStrictNumber(raw) {
  const trimmed = raw.trim();
  if (trimmed.length === 0) return Number.NaN;
  const n = Number(trimmed);
  return Number.isFinite(n) ? n : Number.NaN;
}

/**
 * Parse `.tab` or `.csv` text into typed `Float64Array` columns suitable for
 * `rul-sqlite-wasm`.
 *
 * - Numeric columns are stored directly as `Float64Array`.
 * - Categorical / string columns are dictionary-encoded into integer codes
 *   `0, 1, 2, ...` sorted deterministically (lexicographically) so `group_by`
 *   keys are stable and decode back to human-readable labels.
 * - Missing cells in numeric columns are recorded in `nullCount` and stored as
 *   `NaN` (documented `rul-sqlite-wasm` f64/no-NULL boundary).
 *
 * @param {string} text
 * @param {{ delimiter?: "\t" | ",", filename?: string, previewLimit?: number }} [opts]
 */
export function parseTabularText(text, opts = {}) {
  const t0 = performance.now();
  const delimiter = opts.delimiter || detectDelimiter(text, opts.filename);
  const previewLimit = opts.previewLimit ?? 100;

  // Normalize CRLF -> LF and strip trailing empty lines
  const lines = [];
  let start = 0;
  const len = text.length;
  for (let i = 0; i <= len; i++) {
    if (i === len || text.charCodeAt(i) === 10) {
      let end = i;
      if (end > start && text.charCodeAt(end - 1) === 13) end--;
      if (end > start) {
        lines.push(text.slice(start, end));
      }
      start = i + 1;
    }
  }

  if (lines.length < 2) {
    throw new Error("Tabular file must contain a header row and at least one data row.");
  }

  const splitLine = delimiter === "\t" ? (l) => l.split("\t") : splitCsvLine;
  const headers = splitLine(lines[0]).map((h, idx) => {
    const clean = h.trim().replace(/^"|"$/g, "");
    return clean.length > 0 ? clean : `col_${idx}`;
  });
  const colCount = headers.length;
  const rowCount = lines.length - 1;

  // Pass 1: infer column kind (numeric vs categorical) across a sample (up to all rows if needed)
  // For exactness on mixed files, inspect all rows; fast path stays allocation-light.
  const isNumeric = new Array(colCount).fill(true);
  const nonEmptySeen = new Array(colCount).fill(false);
  const rawCols = new Array(colCount);
  for (let c = 0; c < colCount; c++) {
    rawCols[c] = new Array(rowCount);
  }

  const previewRows = [];
  for (let r = 0; r < rowCount; r++) {
    const fields = splitLine(lines[r + 1]);
    if (r < previewLimit) {
      const padded = new Array(colCount);
      for (let c = 0; c < colCount; c++) padded[c] = fields[c] ?? "";
      previewRows.push(padded);
    }
    for (let c = 0; c < colCount; c++) {
      const val = c < fields.length ? fields[c] : "";
      rawCols[c][r] = val;
      if (isNumeric[c]) {
        const trimmed = val.trim();
        if (trimmed.length > 0) {
          nonEmptySeen[c] = true;
          if (!Number.isFinite(Number(trimmed))) {
            isNumeric[c] = false;
          }
        }
      }
    }
  }

  const columns = [];
  for (let c = 0; c < colCount; c++) {
    const raw = rawCols[c];
    const numeric = isNumeric[c] && nonEmptySeen[c];
    if (numeric) {
      const data = new Float64Array(rowCount);
      let nullCount = 0;
      let min = Infinity;
      let max = -Infinity;
      for (let r = 0; r < rowCount; r++) {
        const v = parseStrictNumber(raw[r]);
        if (Number.isNaN(v)) {
          data[r] = Number.NaN;
          nullCount++;
        } else {
          data[r] = v;
          if (v < min) min = v;
          if (v > max) max = v;
        }
      }
      columns.push({
        index: c,
        name: headers[c],
        kind: "numeric",
        data,
        nullCount,
        min: nullCount === rowCount ? Number.NaN : min,
        max: nullCount === rowCount ? Number.NaN : max,
        dictionary: null,
      });
    } else {
      // Deterministic lexicographical dictionary encoding for categorical strings
      const uniqueSet = new Set();
      for (let r = 0; r < rowCount; r++) {
        uniqueSet.add(raw[r].trim());
      }
      const dictionary = Array.from(uniqueSet).sort();
      const labelToCode = new Map();
      for (let i = 0; i < dictionary.length; i++) {
        labelToCode.set(dictionary[i], i);
      }
      const data = new Float64Array(rowCount);
      for (let r = 0; r < rowCount; r++) {
        data[r] = labelToCode.get(raw[r].trim());
      }
      columns.push({
        index: c,
        name: headers[c],
        kind: "categorical",
        data,
        nullCount: 0,
        min: 0,
        max: dictionary.length > 0 ? dictionary.length - 1 : 0,
        dictionary,
      });
    }
  }

  // Pick a primary key column: first numeric column with no NaNs and unique values
  // (or synthesize a _row_id column if none exists).
  let pkColIndex = -1;
  for (let c = 0; c < columns.length; c++) {
    const col = columns[c];
    if (col.kind === "numeric" && col.nullCount === 0) {
      const seen = new Set();
      let unique = true;
      for (let r = 0; r < rowCount; r++) {
        const v = col.data[r];
        if (seen.has(v)) {
          unique = false;
          break;
        }
        seen.add(v);
      }
      if (unique) {
        pkColIndex = c;
        break;
      }
    }
  }

  let synthesizedPk = false;
  if (pkColIndex === -1) {
    const rowIds = new Float64Array(rowCount);
    for (let r = 0; r < rowCount; r++) rowIds[r] = r + 1;
    pkColIndex = columns.length;
    synthesizedPk = true;
    columns.push({
      index: pkColIndex,
      name: "_row_id",
      kind: "numeric",
      data: rowIds,
      nullCount: 0,
      min: 1,
      max: rowCount,
      dictionary: null,
    });
  }

  const parseMs = performance.now() - t0;
  return {
    delimiter,
    rowCount,
    columns,
    pkColIndex,
    synthesizedPk,
    previewRows,
    parseMs,
  };
}

/**
 * Load a parsed tabular dataset into a `rul-sqlite-wasm` `Engine` instance and
 * build the PK index.
 *
 * @param {any} EngineCtor
 * @param {ReturnType<typeof parseTabularText>} parsed
 * @param {string} [tableName]
 */
export function loadIntoEngine(EngineCtor, parsed, tableName = "dataset") {
  const tLoad = performance.now();
  const engine = new EngineCtor();
  engine.create_table(tableName);
  for (const col of parsed.columns) {
    engine.add_column(tableName, col.data);
  }
  const loadMs = performance.now() - tLoad;

  const tPk = performance.now();
  engine.build_pk_index(tableName, parsed.pkColIndex);
  const pkBuildMs = performance.now() - tPk;

  return {
    engine,
    tableName,
    parsed,
    loadMs,
    pkBuildMs,

    /**
     * Summary stats for a numeric value column: COUNT, SUM, AVG via rul-sqlite-wasm,
     * plus exact MIN/MAX over the typed Float64Array.
     */
    summary(valueCol) {
      const t0 = performance.now();
      const [count, sum] = engine.count_sum(tableName, valueCol);
      const col = parsed.columns[valueCol];
      const avg = count > 0 ? sum / count : Number.NaN;
      const ms = performance.now() - t0;
      return {
        count,
        sum,
        min: col.min,
        max: col.max,
        avg,
        ms,
      };
    },

    /**
     * Numeric filter (`gt|lt|eq|ge|le|ne`) executed in rul-sqlite-wasm (`filter_count_sum`)
     * plus filtered min/max over matching Float64Array elements.
     */
    filter(filterCol, pred, threshold, valueCol) {
      if (!SUPPORTED_PREDS.includes(pred)) {
        throw new Error(`Unsupported predicate: ${pred}`);
      }
      const t0 = performance.now();
      const [count, sum] = engine.filter_count_sum(
        tableName,
        filterCol,
        pred,
        threshold,
        valueCol
      );
      const wasmMs = performance.now() - t0;

      // Filtered min/max (rul-sqlite-wasm exposes COUNT & SUM; min/max computed over typed array)
      const fData = parsed.columns[filterCol].data;
      const vData = parsed.columns[valueCol].data;
      let min = Infinity;
      let max = -Infinity;
      for (let i = 0; i < fData.length; i++) {
        const fv = fData[i];
        let match = false;
        if (pred === "gt") match = fv > threshold;
        else if (pred === "lt") match = fv < threshold;
        else if (pred === "eq") match = fv === threshold;
        else if (pred === "ge") match = fv >= threshold;
        else if (pred === "le") match = fv <= threshold;
        else if (pred === "ne") match = fv !== threshold;
        if (match) {
          const vv = vData[i];
          if (vv < min) min = vv;
          if (vv > max) max = vv;
        }
      }
      const avg = count > 0 ? sum / count : Number.NaN;
      return {
        count,
        sum,
        avg,
        min: count > 0 ? min : Number.NaN,
        max: count > 0 ? max : Number.NaN,
        ms: wasmMs,
      };
    },

    /**
     * PK range aggregate over `lo <= pk < hi` via rul-sqlite-wasm sorted binary search.
     */
    pkRange(lo, hi, valueCol) {
      const t0 = performance.now();
      const [count, sum] = engine.range_count_sum(tableName, lo, hi, valueCol);
      const ms = performance.now() - t0;
      return {
        count,
        sum,
        avg: count > 0 ? sum / count : Number.NaN,
        ms,
      };
    },

    /**
     * PK point lookup via rul-sqlite-wasm binary search.
     */
    pkPoint(key, valueCol) {
      const t0 = performance.now();
      const value = engine.point(tableName, key, valueCol);
      const ms = performance.now() - t0;
      return { value, ms };
    },

    /**
     * GROUP BY facets via rul-sqlite-wasm single-pass glue kernel, decoded through
     * categorical dictionary when applicable.
     */
    groupBy(groupCol, valueCol) {
      const t0 = performance.now();
      const res = engine.group_by(tableName, groupCol, valueCol);
      const ms = performance.now() - t0;
      const gCol = parsed.columns[groupCol];
      const groups = [];
      for (let i = 0; i < res.keys.length; i++) {
        const key = res.keys[i];
        const count = res.counts[i];
        const sum = res.sums[i];
        const label =
          gCol.dictionary !== null ? gCol.dictionary[key] ?? String(key) : String(key);
        groups.push({
          key,
          label,
          count,
          sum,
          avg: count > 0 ? sum / count : Number.NaN,
        });
      }
      return { groups, ms };
    },
  };
}
