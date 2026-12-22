//! HTTP integration tests for PoC 1A (`dataverse-rulite-search`).
//!
//! Spins up the real Axum HTTP server on an ephemeral loopback port (`127.0.0.1:0`)
//! backed by a zero-copy mmap `rulite-vec` collection with persisted `RULQ1` SQ8 sidecar,
//! exercises `GET /health`, `GET /search` (direct and Dataverse `?params=...`),
//! and `POST /search` (unfiltered, pre-filtered, raw vector, `filterQueries`, and
//! `AbstractExternalSearchServiceBean` envelope mode), and checks exact JSON schema
//! and exact oracle agreement.

#![forbid(unsafe_code)]

use std::sync::Arc;

use dataverse_rulite_search::dataset::{
    brute_force_oracle, build_and_persist_store, format_pid, generate_query_vector,
    open_mmap_index, record_meta, Distribution, DEFAULT_SEED, RUL_SQLITE_REV,
};
use dataverse_rulite_search::embed::hash_embed_text;
use dataverse_rulite_search::server::{
    build_router, AppState, HealthResponse, SearchEnvelope, SearchHit, ServerConfig,
};
use rulite_vec::{MetaFilter, Metric, Predicate};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn send_http(addr: std::net::SocketAddr, raw_req: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    stream
        .write_all(raw_req.as_bytes())
        .await
        .expect("write request");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.expect("read response");
    let text = String::from_utf8(buf).expect("utf8 response");
    let (head, body) = text.split_once("\r\n\r\n").expect("valid HTTP response");
    let status_line = head.lines().next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");
    (status, body.to_string())
}

fn assert_valid_dataverse_hits(hits: &[SearchHit], expected_len: usize) {
    assert_eq!(hits.len(), expected_len, "unexpected result count");
    for (i, h) in hits.iter().enumerate() {
        assert!(
            h.pid.starts_with("doi:10.7910/DVN/"),
            "invalid PID format: {}",
            h.pid
        );
        assert_eq!(h.pid.len(), "doi:10.7910/DVN/000001".len());
        assert!(h.distance.is_finite(), "non-finite distance at index {i}");
        if i > 0 {
            assert!(
                hits[i - 1].distance <= h.distance,
                "results not sorted ascending by Distance: {} > {}",
                hits[i - 1].distance,
                h.distance
            );
        }
    }
}

fn parse_pid_id(pid: &str) -> u64 {
    pid.strip_prefix("doi:10.7910/DVN/")
        .expect("PID prefix")
        .parse()
        .expect("numeric PID suffix")
}

#[tokio::test]
async fn test_http_endpoints_and_exact_oracle() {
    let rows = 2_000usize;
    let dim = 128usize;
    let dist = Distribution::Clustered;
    let seed = DEFAULT_SEED;
    let tmp_dir =
        std::env::temp_dir().join(format!("dataverse_rulite_http_test_{}", std::process::id()));

    build_and_persist_store(&tmp_dir, rows, dim, dist, Metric::Cosine, seed, false)
        .expect("build store");
    let opened = open_mmap_index(&tmp_dir, false).expect("open mmap store");

    let state = Arc::new(AppState {
        index: opened,
        config: ServerConfig {
            rerank_k: 128,
            dataverse_envelope: false,
        },
    });
    let app = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });

    // 1. GET /health
    let (status, body) = send_http(
        addr,
        &format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(status, 200, "GET /health body={body}");
    let health: HealthResponse = serde_json::from_str(&body).expect("parse health JSON");
    assert_eq!(health.status, "ok");
    assert_eq!(health.rows, rows);
    assert_eq!(health.dim, dim);
    assert!(health.mmap);
    assert!(health.ann_mapped);
    assert!(health.cold_load_ms >= 0.0);
    assert_eq!(health.rul_sqlite_rev, RUL_SQLITE_REV);

    // 2. GET /search?q=climate+policy&per_page=10 (direct query string)
    let (status, body) = send_http(
        addr,
        &format!(
            "GET /search?q=climate+policy&per_page=10 HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(status, 200, "GET /search body={body}");
    // Verify raw JSON key names ("PID", "Distance") explicitly
    let raw_val: serde_json::Value = serde_json::from_str(&body).expect("json array");
    let raw_arr = raw_val.as_array().expect("bare JSON array");
    assert_eq!(raw_arr.len(), 10);
    assert!(raw_arr[0].get("PID").is_some());
    assert!(raw_arr[0].get("Distance").is_some());

    let get_hits: Vec<SearchHit> = serde_json::from_str(&body).expect("parse SearchHit vec");
    assert_valid_dataverse_hits(&get_hits, 10);

    // Verify GET /search matches brute-force oracle for hash_embed_text("climate policy", dim)
    let text_vec = hash_embed_text("climate policy", dim);
    let oracle_text = brute_force_oracle(rows, dim, dist, Metric::Cosine, seed, &text_vec, 10, &[]);
    for (got, &(want_id, want_d)) in get_hits.iter().zip(&oracle_text) {
        assert_eq!(got.pid, format_pid(want_id));
        assert_eq!(got.distance.to_bits(), want_d.to_bits());
    }

    // 3. GET /search?params=... (exact GetExternalSearchServiceBean format) + envelope=true
    let (status, body) = send_http(
        addr,
        &format!(
            "GET /search?params=q%3Dclimate%2Bpolicy%26start%3D0%26per_page%3D5%26fq0%3Dcollection_id%3A2&envelope=true HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(status, 200, "GET /search?params body={body}");
    let env: SearchEnvelope = serde_json::from_str(&body).expect("parse SearchEnvelope");
    assert_valid_dataverse_hits(&env.results, 5);
    for h in &env.results {
        let meta = record_meta((parse_pid_id(&h.pid) - 1) as usize, seed);
        assert_eq!(meta.collection_id, 2.0);
    }

    // 4. POST /search (unfiltered raw vector) — exact bit-for-bit check vs oracle
    let qvec = generate_query_vector(7, dim, dist, seed, None);
    let post_unfiltered = serde_json::json!({
        "vector": qvec,
        "numResultsPerPage": 10
    })
    .to_string();
    let (status, body) = send_http(
        addr,
        &format!(
            "POST /search HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{post_unfiltered}",
            post_unfiltered.len()
        ),
    )
    .await;
    assert_eq!(status, 200, "POST /search unfiltered body={body}");
    let post_hits: Vec<SearchHit> = serde_json::from_str(&body).expect("parse POST hits");
    assert_valid_dataverse_hits(&post_hits, 10);
    let oracle_u = brute_force_oracle(rows, dim, dist, Metric::Cosine, seed, &qvec, 10, &[]);
    for (got, &(want_id, want_d)) in post_hits.iter().zip(&oracle_u) {
        assert_eq!(got.pid, format_pid(want_id));
        assert_eq!(got.distance.to_bits(), want_d.to_bits());
    }

    // 5. POST /search (pre-filtered: collection_id + pub_year range + subject_id)
    let post_filtered = serde_json::json!({
        "vector": qvec,
        "numResultsPerPage": 10,
        "collection_id": 3,
        "pub_year_min": 2010,
        "pub_year_max": 2022
    })
    .to_string();
    let (status, body) = send_http(
        addr,
        &format!(
            "POST /search HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{post_filtered}",
            post_filtered.len()
        ),
    )
    .await;
    assert_eq!(status, 200, "POST /search filtered body={body}");
    let filt_hits: Vec<SearchHit> = serde_json::from_str(&body).expect("parse filtered POST hits");
    assert_valid_dataverse_hits(&filt_hits, 10);

    let filters = [
        MetaFilter {
            column: "collection_id".into(),
            pred: Predicate::Eq,
            threshold: 3.0,
        },
        MetaFilter {
            column: "pub_year".into(),
            pred: Predicate::Ge,
            threshold: 2010.0,
        },
        MetaFilter {
            column: "pub_year".into(),
            pred: Predicate::Le,
            threshold: 2022.0,
        },
    ];
    let oracle_f = brute_force_oracle(rows, dim, dist, Metric::Cosine, seed, &qvec, 10, &filters);
    for (got, &(want_id, want_d)) in filt_hits.iter().zip(&oracle_f) {
        assert_eq!(got.pid, format_pid(want_id));
        assert_eq!(got.distance.to_bits(), want_d.to_bits());
        let meta = record_meta((want_id - 1) as usize, seed);
        assert_eq!(meta.collection_id, 3.0);
        assert!(meta.pub_year >= 2010.0 && meta.pub_year <= 2022.0);
    }

    // 6. POST /search with Dataverse `PostExternalSearchServiceBean` payload + `filterQueries`
    let dv_post = serde_json::json!({
        "query": "genomics metadata",
        "filterQueries": ["collection_id:1", "publicationDate:[2015 TO 2025]"],
        "sortField": "score",
        "sortOrder": "desc",
        "paginationStart": 0,
        "onlyDataRelatedToMe": false,
        "numResultsPerPage": 5
    })
    .to_string();
    let (status, body) = send_http(
        addr,
        &format!(
            "POST /search HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{dv_post}",
            dv_post.len()
        ),
    )
    .await;
    assert_eq!(status, 200, "POST /search Dataverse payload body={body}");
    let dv_hits: Vec<SearchHit> = serde_json::from_str(&body).expect("parse Dataverse POST hits");
    assert_valid_dataverse_hits(&dv_hits, 5);
    for h in &dv_hits {
        let meta = record_meta((parse_pid_id(&h.pid) - 1) as usize, seed);
        assert_eq!(meta.collection_id, 1.0);
        assert!(meta.pub_year >= 2015.0 && meta.pub_year <= 2025.0);
    }

    // 7. Bad vector dimension returns 400
    let bad_vec = serde_json::json!({ "vector": [1.0, 2.0, 3.0] }).to_string();
    let (status, _body) = send_http(
        addr,
        &format!(
            "POST /search HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bad_vec}",
            bad_vec.len()
        ),
    )
    .await;
    assert_eq!(status, 400);

    server.abort();
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
