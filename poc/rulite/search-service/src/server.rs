//! HTTP handlers implementing Harvard Dataverse's external search service
//! contract (`GetExternalSearchServiceBean` and `PostExternalSearchServiceBean`).

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rulite_vec::{AnnPolicy, MetaFilter, Predicate, QuantCodec, SearchBackend};
use serde::{Deserialize, Serialize};

use crate::dataset::{format_pid, OpenedIndex, RUL_SQLITE_REV};
use crate::embed::hash_embed_text;

pub const DEFAULT_TOP_K: usize = 10;
pub const MAX_TOP_K: usize = 1000;
pub const DEFAULT_RERANK_K: usize = 64;

/// Runtime configuration for the HTTP search server.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Rerank candidate budget for SQ8 quantized scan (`exact f64` rerank).
    pub rerank_k: usize,
    /// When true, wrap search hits in `{"results": [...]}` to match
    /// `AbstractExternalSearchServiceBean.java` lines 55-56.
    /// Default `false` emits a bare JSON array `[ { "PID": ..., "Distance": ... } ]`
    /// matching `doc/sphinx-guides/source/developers/search-services.rst` and `POC_BRIEF.md`.
    pub dataverse_envelope: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            rerank_k: DEFAULT_RERANK_K,
            dataverse_envelope: false,
        }
    }
}

/// Shared immutable application state across HTTP worker threads.
pub struct AppState {
    pub index: OpenedIndex,
    pub config: ServerConfig,
}

/// Single Dataverse search hit (`PID` + `Distance`, ordered smallest distance first).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SearchHit {
    #[serde(rename = "PID")]
    pub pid: String,
    #[serde(rename = "Distance")]
    pub distance: f64,
}

/// Optional envelope matching `AbstractExternalSearchServiceBean.java`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SearchEnvelope {
    pub results: Vec<SearchHit>,
}

/// Health payload for `GET /health`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub rows: usize,
    pub dim: usize,
    pub mmap: bool,
    pub cold_load_ms: f64,
    pub rul_sqlite_rev: String,
    pub ann_mapped: bool,
    pub hnsw_loaded: bool,
}

/// JSON request payload for `POST /search`.
///
/// Accepts both `PostExternalSearchServiceBean`'s standard fields (`query`,
/// `filterQueries`, `numResultsPerPage`, `paginationStart`, etc.) and direct
/// PoC semantic/hybrid fields (`q`, `k`, `vector`, `collection_id`,
/// `subject_id`, `pub_year_min`, `pub_year_max`, `exact`, `envelope`).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct PostSearchRequest {
    pub query: Option<String>,
    pub q: Option<String>,
    pub vector: Option<Vec<f32>>,
    #[serde(rename = "numResultsPerPage")]
    pub num_results_per_page: Option<usize>,
    #[serde(rename = "paginationStart")]
    pub pagination_start: Option<usize>,
    pub k: Option<usize>,
    pub per_page: Option<usize>,
    #[serde(rename = "filterQueries", default)]
    pub filter_queries: Vec<String>,
    pub collection_id: Option<f64>,
    pub subject_id: Option<f64>,
    pub pub_year_min: Option<f64>,
    pub pub_year_max: Option<f64>,
    pub exact: Option<bool>,
    pub envelope: Option<bool>,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
}

fn bad_request(msg: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(ErrorBody { error: msg.into() }),
    )
        .into_response()
}

fn internal_error(msg: impl Into<String>) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ErrorBody { error: msg.into() }),
    )
        .into_response()
}

/// Build the Axum router with `GET /health`, `GET /search`, and `POST /search`.
pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(handle_health))
        .route("/search", get(handle_get_search).post(handle_post_search))
        .with_state(state)
}

async fn handle_health(State(state): State<Arc<AppState>>) -> Response {
    let col = match state.index.collection() {
        Ok(c) => c,
        Err(e) => return internal_error(format!("collection unavailable: {e}")),
    };
    Json(HealthResponse {
        status: "ok".to_string(),
        rows: col.len(),
        dim: col.dim(),
        mmap: col.is_vec_mapped(),
        cold_load_ms: state.index.cold_load_ms,
        rul_sqlite_rev: RUL_SQLITE_REV.to_string(),
        ann_mapped: state.index.sq8_mapped,
        hnsw_loaded: state.index.hnsw_loaded,
    })
    .into_response()
}

async fn handle_get_search(
    State(state): State<Arc<AppState>>,
    Query(raw_params): Query<HashMap<String, String>>,
) -> Response {
    // Support both Dataverse `GetExternalSearchServiceBean` (`?params=q%3D...%26per_page%3D10`)
    // and direct query parameters (`?q=...&per_page=10&collection_id=...`).
    let mut params = raw_params;
    if let Some(nested) = params.get("params").cloned() {
        for (k, v) in parse_query_pairs(&nested) {
            params.entry(k).or_insert(v);
        }
    }

    let query_text = params
        .get("q")
        .or_else(|| params.get("query"))
        .cloned()
        .unwrap_or_default();

    let per_page = parse_usize_param(&params, &["k", "per_page", "numResultsPerPage"])
        .unwrap_or(DEFAULT_TOP_K);
    let start = parse_usize_param(&params, &["start", "paginationStart"]).unwrap_or(0);
    let exact = parse_bool_param(&params, "exact").unwrap_or(false);
    let use_envelope =
        parse_bool_param(&params, "envelope").unwrap_or(state.config.dataverse_envelope);

    let mut filters = Vec::new();
    if let Err(msg) = append_numeric_filter(&params, "collection_id", Predicate::Eq, &mut filters) {
        return bad_request(msg);
    }
    if let Err(msg) = append_numeric_filter(&params, "subject_id", Predicate::Eq, &mut filters) {
        return bad_request(msg);
    }
    if let Err(msg) = append_numeric_filter(&params, "pub_year_min", Predicate::Ge, &mut filters) {
        return bad_request(msg);
    }
    if let Err(msg) = append_numeric_filter(&params, "pub_year_max", Predicate::Le, &mut filters) {
        return bad_request(msg);
    }

    // Parse Dataverse `fq0`, `fq1`, ... or `fq` filter queries
    for (k, v) in &params {
        if k == "fq" || (k.starts_with("fq") && k[2..].chars().all(|c| c.is_ascii_digit())) {
            parse_fq_expression(v, &mut filters);
        }
    }

    let col = match state.index.collection() {
        Ok(c) => c,
        Err(e) => return internal_error(format!("collection unavailable: {e}")),
    };
    let qvec = hash_embed_text(&query_text, col.dim());

    execute_search(
        &state,
        &qvec,
        start,
        per_page,
        &filters,
        exact,
        use_envelope,
    )
}

async fn handle_post_search(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PostSearchRequest>,
) -> Response {
    let col = match state.index.collection() {
        Ok(c) => c,
        Err(e) => return internal_error(format!("collection unavailable: {e}")),
    };
    let dim = col.dim();

    let qvec = match req.vector {
        Some(v) => {
            if v.len() != dim {
                return bad_request(format!(
                    "vector length {} does not match collection dim {dim}",
                    v.len()
                ));
            }
            if v.iter().any(|x| !x.is_finite()) {
                return bad_request("vector contains non-finite value");
            }
            v
        }
        None => {
            let text = req.query.or(req.q).unwrap_or_default();
            hash_embed_text(&text, dim)
        }
    };

    let per_page = req
        .k
        .or(req.num_results_per_page)
        .or(req.per_page)
        .unwrap_or(DEFAULT_TOP_K);
    let start = req.pagination_start.unwrap_or(0);
    let exact = req.exact.unwrap_or(false);
    let use_envelope = req.envelope.unwrap_or(state.config.dataverse_envelope);

    let mut filters = Vec::new();
    if let Some(v) = req.collection_id {
        if !v.is_finite() {
            return bad_request("collection_id must be finite");
        }
        filters.push(MetaFilter {
            column: "collection_id".into(),
            pred: Predicate::Eq,
            threshold: v,
        });
    }
    if let Some(v) = req.subject_id {
        if !v.is_finite() {
            return bad_request("subject_id must be finite");
        }
        filters.push(MetaFilter {
            column: "subject_id".into(),
            pred: Predicate::Eq,
            threshold: v,
        });
    }
    if let Some(v) = req.pub_year_min {
        if !v.is_finite() {
            return bad_request("pub_year_min must be finite");
        }
        filters.push(MetaFilter {
            column: "pub_year".into(),
            pred: Predicate::Ge,
            threshold: v,
        });
    }
    if let Some(v) = req.pub_year_max {
        if !v.is_finite() {
            return bad_request("pub_year_max must be finite");
        }
        filters.push(MetaFilter {
            column: "pub_year".into(),
            pred: Predicate::Le,
            threshold: v,
        });
    }
    for fq in &req.filter_queries {
        parse_fq_expression(fq, &mut filters);
    }

    execute_search(
        &state,
        &qvec,
        start,
        per_page,
        &filters,
        exact,
        use_envelope,
    )
}

fn execute_search(
    state: &AppState,
    qvec: &[f32],
    start: usize,
    per_page: usize,
    filters: &[MetaFilter],
    exact: bool,
    use_envelope: bool,
) -> Response {
    let col = match state.index.collection() {
        Ok(c) => c,
        Err(e) => return internal_error(format!("collection unavailable: {e}")),
    };

    let per_page = per_page.clamp(1, MAX_TOP_K);
    let total_k = start.saturating_add(per_page).min(col.len().max(1));
    let filter_opt = (!filters.is_empty()).then_some(filters);

    let hits = if exact {
        match col.search(qvec, total_k, filter_opt) {
            Ok(h) => h,
            Err(e) => return internal_error(format!("exact search failed: {e}")),
        }
    } else {
        let rerank_k = state.config.rerank_k.max(total_k);
        let policy = AnnPolicy::high_99()
            .force(SearchBackend::QuantizedScan {
                codec: QuantCodec::Sq8,
            })
            .with_rerank(rerank_k);
        match col.search_with_policy(qvec, total_k, policy, filter_opt) {
            Ok(out) => out.hits,
            Err(e) => return internal_error(format!("SQ8 search failed: {e}")),
        }
    };

    let page: Vec<SearchHit> = hits
        .into_iter()
        .skip(start)
        .take(per_page)
        .map(|h| SearchHit {
            pid: format_pid(h.id),
            distance: h.distance,
        })
        .collect();

    if use_envelope {
        Json(SearchEnvelope { results: page }).into_response()
    } else {
        Json(page).into_response()
    }
}

fn parse_usize_param(params: &HashMap<String, String>, keys: &[&str]) -> Option<usize> {
    for &k in keys {
        if let Some(v) = params.get(k) {
            if let Ok(n) = v.parse::<usize>() {
                return Some(n);
            }
        }
    }
    None
}

fn parse_bool_param(params: &HashMap<String, String>, key: &str) -> Option<bool> {
    params
        .get(key)
        .map(|v| matches!(v.as_str(), "1" | "true" | "TRUE" | "yes"))
}

fn append_numeric_filter(
    params: &HashMap<String, String>,
    key: &str,
    pred: Predicate,
    out: &mut Vec<MetaFilter>,
) -> Result<(), String> {
    if let Some(raw) = params.get(key) {
        let val: f64 = raw
            .parse()
            .map_err(|_| format!("invalid numeric value for {key}: {raw:?}"))?;
        if !val.is_finite() {
            return Err(format!("{key} must be finite"));
        }
        let col_name = match key {
            "pub_year_min" | "pub_year_max" => "pub_year",
            other => other,
        };
        out.push(MetaFilter {
            column: col_name.into(),
            pred,
            threshold: val,
        });
    }
    Ok(())
}

/// Parse simple Dataverse/Solr filter expressions such as:
/// - `collection_id:3`
/// - `subject_id:5`
/// - `pub_year:2020`
/// - `pub_year:[2018 TO 2024]` or `publicationDate:[2018 TO 2024]`
fn parse_fq_expression(expr: &str, out: &mut Vec<MetaFilter>) {
    let trimmed = expr.trim();
    let Some((raw_field, raw_val)) = trimmed.split_once(':') else {
        return;
    };
    let field = match raw_field.trim() {
        "collection_id" => "collection_id",
        "subject_id" => "subject_id",
        "pub_year" | "publicationDate" => "pub_year",
        _ => return,
    };
    let val = raw_val.trim();
    if val.starts_with('[') && val.ends_with(']') {
        let inner = &val[1..val.len() - 1];
        if let Some((lo_s, hi_s)) = inner.split_once(" TO ") {
            if let Ok(lo) = lo_s.trim().parse::<f64>() {
                if lo.is_finite() {
                    out.push(MetaFilter {
                        column: field.into(),
                        pred: Predicate::Ge,
                        threshold: lo,
                    });
                }
            }
            if let Ok(hi) = hi_s.trim().parse::<f64>() {
                if hi.is_finite() {
                    out.push(MetaFilter {
                        column: field.into(),
                        pred: Predicate::Le,
                        threshold: hi,
                    });
                }
            }
        }
        return;
    }
    if let Ok(num) = val.trim_matches('"').parse::<f64>() {
        if num.is_finite() {
            out.push(MetaFilter {
                column: field.into(),
                pred: Predicate::Eq,
                threshold: num,
            });
        }
    }
}

/// Minimal percent-decoding query parser for Dataverse's nested `?params=...`.
fn parse_query_pairs(input: &str) -> Vec<(String, String)> {
    input
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(part), String::new()),
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
