//! HTTP server entrypoint for the Dataverse `rulite-vec` external search PoC.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use dataverse_rulite_search::dataset::{
    build_and_persist_store, open_mmap_index, Distribution, DEFAULT_SEED,
};
use dataverse_rulite_search::server::{build_router, AppState, ServerConfig, DEFAULT_RERANK_K};
use rulite_vec::Metric;

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let args: Vec<String> = std::env::args().collect();

    let bind = arg_val(&args, "--bind")
        .or_else(|| std::env::var("RULITE_BIND").ok())
        .unwrap_or_else(|| "0.0.0.0:8090".to_string());
    let data_dir = PathBuf::from(
        arg_val(&args, "--data-dir")
            .or_else(|| std::env::var("RULITE_DATA_DIR").ok())
            .unwrap_or_else(|| "/tmp/dataverse-rulite-index".to_string()),
    );
    let rows: usize = arg_val(&args, "--rows")
        .or_else(|| std::env::var("RULITE_ROWS").ok())
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000);
    let dim: usize = arg_val(&args, "--dim")
        .or_else(|| std::env::var("RULITE_DIM").ok())
        .and_then(|s| s.parse().ok())
        .unwrap_or(128);
    let dist_str = arg_val(&args, "--dist")
        .or_else(|| std::env::var("RULITE_DIST").ok())
        .unwrap_or_else(|| "clustered".to_string());
    let dist = Distribution::parse(&dist_str)?;
    let rerank_k: usize = arg_val(&args, "--rerank-k")
        .or_else(|| std::env::var("RULITE_RERANK_K").ok())
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_RERANK_K);
    let with_hnsw = has_flag(&args, "--hnsw")
        || std::env::var("RULITE_HNSW")
            .map(|v| v == "1" || v == "true")
            .unwrap_or(false);
    let rebuild = has_flag(&args, "--rebuild");
    let dataverse_envelope = has_flag(&args, "--dataverse-envelope")
        || std::env::var("RULITE_DATAVERSE_ENVELOPE")
            .map(|v| v == "1" || v == "true")
            .unwrap_or(false);

    let manifest_path = data_dir.join("MANIFEST");
    if rebuild || !manifest_path.exists() {
        eprintln!(
            "building synthetic Dataverse index at {} ({rows} rows x {dim}d, dist={}, hnsw={with_hnsw})...",
            data_dir.display(),
            dist.as_str()
        );
        let report = build_and_persist_store(
            &data_dir,
            rows,
            dim,
            dist,
            Metric::Cosine,
            DEFAULT_SEED,
            with_hnsw,
        )?;
        eprintln!(
            "built in {:.1} ms (ingest+flush={:.1} ms, sq8_persist={:.1} ms, sq8_disk={:.2} MiB)",
            report.total_ms,
            report.ingest_flush_ms,
            report.sq8_persist.total_ms,
            report.sq8_persist.sq8_disk_bytes as f64 / (1024.0 * 1024.0)
        );
    }

    let index = open_mmap_index(&data_dir, with_hnsw)?;
    let col = index.collection()?;
    eprintln!(
        "opened mmap index: rows={} dim={} mmap={} ann_mapped={} hnsw_loaded={} cold_load_ms={:.3}",
        col.len(),
        col.dim(),
        col.is_vec_mapped(),
        index.sq8_mapped,
        index.hnsw_loaded,
        index.cold_load_ms
    );

    let state = Arc::new(AppState {
        index,
        config: ServerConfig {
            rerank_k,
            dataverse_envelope,
        },
    });

    let app = build_router(state);
    let addr: SocketAddr = bind.parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("dataverse-rulite-search listening on http://{addr}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
