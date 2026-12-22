//! Benchmark and exact-equality verification harness for PoC 1A (`dataverse-rulite-search`).
//!
//! Follows `rul-sqlite`'s benchmarking discipline:
//! 1. Verifies exact equality (`recall@10 == 1.0000` and bit-exact `f64` distance order)
//!    against an independent brute-force `f64` oracle BEFORE recording any timings.
//! 2. Measures index build/persist ms, cold mmap reopen ms, unfiltered and 12.5%-filtered
//!    p50/p99 latency & QPS, and process RSS / dirty heap growth via `/proc/self`.
//!
//! Run with:
//!   RUSTFLAGS="-C target-cpu=native" cargo run --release --bin bench

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use dataverse_rulite_search::dataset::{
    brute_force_oracle, build_and_persist_store, cluster_centroids, exact_distance,
    generate_query_vector, generate_vector, open_mmap_index, Distribution, DEFAULT_SEED,
    RUL_SQLITE_REV,
};
use rulite_vec::{
    AnnPolicy, Hit, MetaFilter, Metric, Neighbor, Predicate, QuantCodec, QuantScratch,
    SearchBackend,
};

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

#[derive(Clone, Copy, Debug, Default)]
struct MemSnapshot {
    vm_rss_kib: u64,
    vm_hwm_kib: u64,
    rss_anon_kib: u64,
    rss_file_kib: u64,
    private_dirty_kib: u64,
}

fn read_mem_snapshot() -> MemSnapshot {
    let mut snap = MemSnapshot::default();
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(v) = parse_proc_kib(line, "VmRSS:") {
                snap.vm_rss_kib = v;
            } else if let Some(v) = parse_proc_kib(line, "VmHWM:") {
                snap.vm_hwm_kib = v;
            } else if let Some(v) = parse_proc_kib(line, "RssAnon:") {
                snap.rss_anon_kib = v;
            } else if let Some(v) = parse_proc_kib(line, "RssFile:") {
                snap.rss_file_kib = v;
            }
        }
    }
    if let Ok(smaps) = std::fs::read_to_string("/proc/self/smaps_rollup") {
        for line in smaps.lines() {
            if let Some(v) = parse_proc_kib(line, "Private_Dirty:") {
                snap.private_dirty_kib = v;
            }
        }
    }
    snap
}

fn parse_proc_kib(line: &str, prefix: &str) -> Option<u64> {
    let rest = line.strip_prefix(prefix)?.trim();
    rest.split_whitespace().next()?.parse::<u64>().ok()
}

fn percentile_ms(samples_ms: &[f64], pct: f64) -> f64 {
    if samples_ms.is_empty() {
        return 0.0;
    }
    let mut sorted = samples_ms.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = (((sorted.len() - 1) as f64) * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn qps_from_samples_ms(samples_ms: &[f64]) -> f64 {
    let total_sec: f64 = samples_ms.iter().sum::<f64>() / 1000.0;
    if total_sec <= 0.0 {
        0.0
    } else {
        (samples_ms.len() as f64) / total_sec
    }
}

#[allow(clippy::too_many_arguments)]
fn run_suite(
    base_dir: &Path,
    rows: usize,
    dim: usize,
    dist: Distribution,
    nq: usize,
    gate_queries: usize,
    rerank_k: usize,
    with_hnsw: bool,
    cold_only: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let metric = Metric::Cosine;
    let k = 10usize;
    let dir = base_dir.join(format!("{}_{rows}x{dim}", dist.as_str()));

    println!("\n================================================================================");
    println!(
        "PoC 1A Benchmark | dist={} | rows={} | dim={} | metric={:?} | rerank_k={} | hnsw={} | rul-sqlite={}",
        dist.as_str(),
        rows,
        dim,
        metric,
        rerank_k,
        with_hnsw,
        RUL_SQLITE_REV
    );
    println!("================================================================================");

    if !cold_only || !dir.join("MANIFEST").exists() {
        let build =
            build_and_persist_store(&dir, rows, dim, dist, metric, DEFAULT_SEED, with_hnsw)?;
        println!(
            "BUILD & PERSIST: total={:.2} ms | ingest+flush={:.2} ms | sq8_persist={:.2} ms (build={:.2} ms, write={:.2} ms, map={:.2} ms, sq8_disk={:.2} MiB)",
            build.total_ms,
            build.ingest_flush_ms,
            build.sq8_persist.total_ms,
            build.sq8_persist.build_ms,
            build.sq8_persist.write_ms,
            build.sq8_persist.map_ms,
            build.sq8_persist.sq8_disk_bytes as f64 / (1024.0 * 1024.0),
        );
        if let Some(hs) = build.hnsw_persist {
            println!(
                "HNSW PERSIST (RULH1): total={:.2} ms (build={:.2} ms, write={:.2} ms, disk={:.2} MiB, ram={:.2} MiB)",
                hs.total_ms,
                hs.build_ms,
                hs.write_ms,
                hs.disk_bytes as f64 / (1024.0 * 1024.0),
                hs.memory_bytes as f64 / (1024.0 * 1024.0),
            );
        }
        println!(
            "DATA SHAPE PROBE: {:?} (raw .vec = {:.2} MiB)",
            build.sq8_persist.shape,
            (rows * dim * 4) as f64 / (1024.0 * 1024.0)
        );
    }

    let mem_before_open = read_mem_snapshot();
    let opened = open_mmap_index(&dir, with_hnsw)?;
    let col = opened.collection()?;
    let mem_after_open = read_mem_snapshot();

    assert!(col.is_vec_mapped(), "expected zero-copy mmap .vec backing");
    assert!(
        opened.sq8_mapped,
        "expected zero-copy mmap RULQ1 SQ8 sidecar"
    );
    println!(
        "COLD MMAP REOPEN: cold_load_ms={:.3} ms | is_vec_mapped={} | is_ann_mapped={} | hnsw_loaded={}",
        opened.cold_load_ms,
        col.is_vec_mapped(),
        col.is_ann_mapped(),
        opened.hnsw_loaded
    );
    println!(
        "MEMORY (before open -> after cold open): VmRSS {:.2} -> {:.2} MiB | RssAnon {:.2} -> {:.2} MiB | Private_Dirty {:.2} -> {:.2} MiB",
        mem_before_open.vm_rss_kib as f64 / 1024.0,
        mem_after_open.vm_rss_kib as f64 / 1024.0,
        mem_before_open.rss_anon_kib as f64 / 1024.0,
        mem_after_open.rss_anon_kib as f64 / 1024.0,
        mem_before_open.private_dirty_kib as f64 / 1024.0,
        mem_after_open.private_dirty_kib as f64 / 1024.0,
    );

    let centroids = (dist == Distribution::Clustered).then(|| cluster_centroids(dim, DEFAULT_SEED));
    let total_queries = nq.max(gate_queries) + 4; // +4 warmups
    let queries: Vec<Vec<f32>> = (0..total_queries)
        .map(|qi| generate_query_vector(qi, dim, dist, DEFAULT_SEED, centroids.as_deref()))
        .collect();

    let filter_12_5 = [MetaFilter {
        column: "collection_id".into(),
        pred: Predicate::Eq,
        threshold: 0.0,
    }];

    let pol_sq8 = AnnPolicy::high_99()
        .force(SearchBackend::QuantizedScan {
            codec: QuantCodec::Sq8,
        })
        .with_rerank(rerank_k);

    // -------------------------------------------------------------------------
    // GATE 1: Exact-equality & recall@10 == 1.0000 BEFORE timing
    // -------------------------------------------------------------------------
    println!(
        "\n--- EXACT-EQUALITY & RECALL GATE ({gate_queries} queries vs brute-force f64 oracle) ---"
    );
    let mut unfilt_recall_hits = 0usize;
    let mut filt_recall_hits = 0usize;
    let mut hnsw_recall_hits = 0usize;

    for (qi, q) in queries.iter().enumerate().take(gate_queries) {
        // 1a. Unfiltered brute-force oracle
        let oracle_u = brute_force_oracle(rows, dim, dist, metric, DEFAULT_SEED, q, k, &[]);
        let exact_u = col.search(q, k, None)?;
        let sq8_u = col.search_with_policy(q, k, pol_sq8, None)?;

        assert_eq!(exact_u.len(), k, "exact unfiltered length mismatch");
        assert_eq!(sq8_u.hits.len(), k, "SQ8 unfiltered length mismatch");

        // Exact mmap MUST match brute-force oracle bit-for-bit on every slot
        for (slot, (got, &(want_id, want_d))) in exact_u.iter().zip(&oracle_u).enumerate() {
            assert_eq!(
                got.id, want_id,
                "exact unfiltered id mismatch at query {qi} slot {slot}"
            );
            assert_eq!(
                got.distance.to_bits(),
                want_d.to_bits(),
                "exact unfiltered distance bit mismatch at query {qi} slot {slot}: got={} want={}",
                got.distance,
                want_d
            );
        }

        // SQ8 + exact rerank MUST match oracle bit-exact f64 distances & order + recall@10 == 1.0000
        let oracle_u_ids: HashSet<u64> = oracle_u.iter().map(|&(id, _)| id).collect();
        unfilt_recall_hits += sq8_u
            .hits
            .iter()
            .filter(|h| oracle_u_ids.contains(&h.id))
            .count();

        for (slot, (got, &(want_id, want_d))) in sq8_u.hits.iter().zip(&oracle_u).enumerate() {
            // Recompute exact distance directly from regenerated source vector
            let src_vec = generate_vector(
                (got.id - 1) as usize,
                dim,
                dist,
                DEFAULT_SEED,
                centroids.as_deref(),
            );
            let recomputed = exact_distance(metric, &src_vec, q);
            assert_eq!(
                got.distance.to_bits(),
                recomputed.to_bits(),
                "SQ8 rerank hit distance not bit-exact at query {qi} slot {slot}"
            );
            assert_eq!(
                got.id, want_id,
                "SQ8 unfiltered top-{k} id mismatch at query {qi} slot {slot} (increase --rerank-k)"
            );
            assert_eq!(
                got.distance.to_bits(),
                want_d.to_bits(),
                "SQ8 unfiltered distance order mismatch at query {qi} slot {slot}"
            );
        }

        // 1b. 12.5%-filtered brute-force oracle (`collection_id == 0`)
        let oracle_f =
            brute_force_oracle(rows, dim, dist, metric, DEFAULT_SEED, q, k, &filter_12_5);
        let exact_f = col.search(q, k, Some(&filter_12_5))?;
        let sq8_f = col.search_with_policy(q, k, pol_sq8, Some(&filter_12_5))?;

        assert_eq!(exact_f.len(), k);
        assert_eq!(sq8_f.hits.len(), k);

        for (slot, (got, &(want_id, want_d))) in exact_f.iter().zip(&oracle_f).enumerate() {
            assert_eq!(
                got.id, want_id,
                "exact filtered id mismatch q={qi} s={slot}"
            );
            assert_eq!(
                got.distance.to_bits(),
                want_d.to_bits(),
                "exact filtered dist mismatch q={qi} s={slot}"
            );
        }

        let oracle_f_ids: HashSet<u64> = oracle_f.iter().map(|&(id, _)| id).collect();
        filt_recall_hits += sq8_f
            .hits
            .iter()
            .filter(|h| oracle_f_ids.contains(&h.id))
            .count();

        for (slot, (got, &(want_id, want_d))) in sq8_f.hits.iter().zip(&oracle_f).enumerate() {
            assert_eq!(
                got.id, want_id,
                "SQ8 filtered top-{k} id mismatch at query {qi} slot {slot}"
            );
            assert_eq!(
                got.distance.to_bits(),
                want_d.to_bits(),
                "SQ8 filtered distance order mismatch at query {qi} slot {slot}"
            );
        }

        // 1c. Optional HNSW (`RULH1`) recall check (approximate ANN, exact f64 distances)
        if opened.hnsw_loaded {
            let pol_hnsw = AnnPolicy::high_99().force(SearchBackend::Hnsw);
            let hnsw_u = col.search_with_policy(q, k, pol_hnsw, None)?;
            hnsw_recall_hits += hnsw_u
                .hits
                .iter()
                .filter(|h| oracle_u_ids.contains(&h.id))
                .count();
            for h in &hnsw_u.hits {
                let src_vec = generate_vector(
                    (h.id - 1) as usize,
                    dim,
                    dist,
                    DEFAULT_SEED,
                    centroids.as_deref(),
                );
                let recomputed = exact_distance(metric, &src_vec, q);
                assert_eq!(
                    h.distance.to_bits(),
                    recomputed.to_bits(),
                    "HNSW hit distance not bit-exact at query {qi}"
                );
            }
        }
    }

    let unfilt_recall = unfilt_recall_hits as f64 / (gate_queries * k) as f64;
    let filt_recall = filt_recall_hits as f64 / (gate_queries * k) as f64;
    assert!(
        (unfilt_recall - 1.0).abs() == 0.0,
        "unfiltered SQ8 recall@10 must be 1.0000, got {unfilt_recall:.4}"
    );
    assert!(
        (filt_recall - 1.0).abs() == 0.0,
        "filtered SQ8 recall@10 must be 1.0000, got {filt_recall:.4}"
    );
    println!(
        "PASS exact mmap vs oracle: bit-exact f64 distances & IDs (unfiltered & 12.5%-filtered)"
    );
    println!(
        "PASS SQ8+rerank (R={rerank_k}) unfiltered: recall@10={unfilt_recall:.4} (bit-exact f64 order)"
    );
    println!(
        "PASS SQ8+rerank (R={rerank_k}) 12.5%-filtered: recall@10={filt_recall:.4} (bit-exact f64 order)"
    );
    if opened.hnsw_loaded {
        let hnsw_recall = hnsw_recall_hits as f64 / (gate_queries * k) as f64;
        println!(
            "INFO HNSW (RULH1) unfiltered: recall@10={hnsw_recall:.4} (bit-exact f64 distances on returned hits)"
        );
    }

    // Also verify zero-alloc hot paths match SQ8 policy output bit-for-bit before timing
    let mut scratch = QuantScratch::with_capacity(dim, rerank_k.max(k));
    let mut rows_buf: Vec<u32> = Vec::with_capacity(rows);
    let mut out_nbs: Vec<Neighbor> = Vec::with_capacity(k);
    let mut out_hits: Vec<Hit> = Vec::with_capacity(k);
    {
        let q = &queries[0];
        let expected_u = col.search_with_policy(q, k, pol_sq8, None)?.hits;
        col.search_hot_with_scratch(
            q,
            k,
            QuantCodec::Sq8,
            rerank_k,
            &mut scratch,
            &mut out_nbs,
            &mut out_hits,
        )?;
        assert_eq!(out_hits, expected_u, "hot unfiltered mismatch vs policy");

        let expected_f = col
            .search_with_policy(q, k, pol_sq8, Some(&filter_12_5))?
            .hits;
        col.search_hot_filtered_with_scratch(
            q,
            k,
            QuantCodec::Sq8,
            rerank_k,
            Some(&filter_12_5),
            &mut rows_buf,
            &mut scratch,
            &mut out_nbs,
            &mut out_hits,
        )?;
        assert_eq!(out_hits, expected_f, "hot filtered mismatch vs policy");
        println!("PASS zero-alloc hot paths (unfiltered & 12.5%-filtered) bit-exact vs policy");
    }

    // -------------------------------------------------------------------------
    // TIMING BENCHMARKS (only after all exact-equality gates passed)
    // -------------------------------------------------------------------------
    println!("\n--- TIMING BENCHMARKS ({nq} queries after 4 warmups) ---");
    for qw in &queries[nq..nq + 4] {
        std::hint::black_box(col.search(qw, k, None)?);
        std::hint::black_box(col.search_with_policy(qw, k, pol_sq8, None)?);
        std::hint::black_box(col.search_with_policy(qw, k, pol_sq8, Some(&filter_12_5))?);
        col.search_hot_with_scratch(
            qw,
            k,
            QuantCodec::Sq8,
            rerank_k,
            &mut scratch,
            &mut out_nbs,
            &mut out_hits,
        )?;
        std::hint::black_box(&out_hits);
        col.search_hot_filtered_with_scratch(
            qw,
            k,
            QuantCodec::Sq8,
            rerank_k,
            Some(&filter_12_5),
            &mut rows_buf,
            &mut scratch,
            &mut out_nbs,
            &mut out_hits,
        )?;
        std::hint::black_box(&out_hits);
    }

    let mem_before_bench = read_mem_snapshot();

    // 1. Unfiltered Exact mmap
    let mut exact_u_ms = Vec::with_capacity(nq);
    for q in &queries[..nq] {
        let t = Instant::now();
        let h = col.search(q, k, None)?;
        exact_u_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(&h);
    }

    // 2. Unfiltered SQ8 + exact rerank (policy API)
    let mut sq8_u_ms = Vec::with_capacity(nq);
    for q in &queries[..nq] {
        let t = Instant::now();
        let h = col.search_with_policy(q, k, pol_sq8, None)?;
        sq8_u_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(&h);
    }

    // 3. Unfiltered SQ8 + exact rerank (zero-alloc hot scratch API)
    let mut sq8_hot_u_ms = Vec::with_capacity(nq);
    for q in &queries[..nq] {
        let t = Instant::now();
        col.search_hot_with_scratch(
            q,
            k,
            QuantCodec::Sq8,
            rerank_k,
            &mut scratch,
            &mut out_nbs,
            &mut out_hits,
        )?;
        sq8_hot_u_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(&out_hits);
    }

    // 4. Optional HNSW (`RULH1`) unfiltered
    let mut hnsw_u_ms = Vec::new();
    if opened.hnsw_loaded {
        let pol_hnsw = AnnPolicy::high_99().force(SearchBackend::Hnsw);
        for qw in &queries[nq..nq + 4] {
            std::hint::black_box(col.search_with_policy(qw, k, pol_hnsw, None)?);
        }
        for q in &queries[..nq] {
            let t = Instant::now();
            let h = col.search_with_policy(q, k, pol_hnsw, None)?;
            hnsw_u_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            std::hint::black_box(&h);
        }
    }

    // 5. 12.5%-filtered Exact mmap
    let mut exact_f_ms = Vec::with_capacity(nq);
    for q in &queries[..nq] {
        let t = Instant::now();
        let h = col.search(q, k, Some(&filter_12_5))?;
        exact_f_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(&h);
    }

    // 6. 12.5%-filtered SQ8 + exact rerank (policy API)
    let mut sq8_f_ms = Vec::with_capacity(nq);
    for q in &queries[..nq] {
        let t = Instant::now();
        let h = col.search_with_policy(q, k, pol_sq8, Some(&filter_12_5))?;
        sq8_f_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(&h);
    }

    // 7. 12.5%-filtered SQ8 + exact rerank (zero-alloc hot scratch API)
    let mut sq8_hot_f_ms = Vec::with_capacity(nq);
    for q in &queries[..nq] {
        let t = Instant::now();
        col.search_hot_filtered_with_scratch(
            q,
            k,
            QuantCodec::Sq8,
            rerank_k,
            Some(&filter_12_5),
            &mut rows_buf,
            &mut scratch,
            &mut out_nbs,
            &mut out_hits,
        )?;
        sq8_hot_f_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(&out_hits);
    }

    let mem_after_bench = read_mem_snapshot();

    let print_row = |label: &str, samples: &[f64]| {
        let p50 = percentile_ms(samples, 0.50);
        let p99 = percentile_ms(samples, 0.99);
        let qps = qps_from_samples_ms(samples);
        println!("{label:<38} | p50={p50:7.3} ms | p99={p99:7.3} ms | QPS={qps:8.1}");
    };

    print_row("Unfiltered Exact mmap", &exact_u_ms);
    print_row("Unfiltered SQ8+rerank (policy)", &sq8_u_ms);
    print_row("Unfiltered SQ8+rerank (hot-scratch)", &sq8_hot_u_ms);
    if !hnsw_u_ms.is_empty() {
        print_row("Unfiltered HNSW (RULH1)", &hnsw_u_ms);
    }
    print_row("12.5%-Filtered Exact mmap", &exact_f_ms);
    print_row("12.5%-Filtered SQ8+rerank (policy)", &sq8_f_ms);
    print_row("12.5%-Filtered SQ8+rerank (hot)", &sq8_hot_f_ms);

    let anon_delta_kib = mem_after_bench
        .rss_anon_kib
        .saturating_sub(mem_before_bench.rss_anon_kib);
    let dirty_delta_kib = mem_after_bench
        .private_dirty_kib
        .saturating_sub(mem_before_bench.private_dirty_kib);
    println!(
        "\nMEMORY (bench loop): VmRSS={:.2} MiB | VmHWM={:.2} MiB | RssAnon={:.2} MiB (delta=+{:.2} KiB) | RssFile={:.2} MiB | Private_Dirty={:.2} MiB (delta=+{:.2} KiB)",
        mem_after_bench.vm_rss_kib as f64 / 1024.0,
        mem_after_bench.vm_hwm_kib as f64 / 1024.0,
        mem_after_bench.rss_anon_kib as f64 / 1024.0,
        anon_delta_kib as f64,
        mem_after_bench.rss_file_kib as f64 / 1024.0,
        mem_after_bench.private_dirty_kib as f64 / 1024.0,
        dirty_delta_kib as f64,
    );

    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let args: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(
        arg_val(&args, "--dir").unwrap_or_else(|| "/tmp/dataverse_rulite_bench".to_string()),
    );
    let rows: usize = arg_val(&args, "--rows")
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000);
    let dim: usize = arg_val(&args, "--dim")
        .and_then(|s| s.parse().ok())
        .unwrap_or(128);
    let nq: usize = arg_val(&args, "--queries")
        .and_then(|s| s.parse().ok())
        .unwrap_or(50);
    let gate_queries: usize = arg_val(&args, "--gate-queries")
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);
    let rerank_k: usize = arg_val(&args, "--rerank-k")
        .and_then(|s| s.parse().ok())
        .unwrap_or(128);
    let dist_arg = arg_val(&args, "--dist").unwrap_or_else(|| "both".to_string());
    let with_hnsw = has_flag(&args, "--hnsw");
    let cold_only = has_flag(&args, "--cold-only");

    let dists = match dist_arg.as_str() {
        "both" => vec![Distribution::Uniform, Distribution::Clustered],
        other => vec![Distribution::parse(other)?],
    };

    for dist in dists {
        // Build HNSW only when requested (and typically most meaningful on clustered data)
        let run_hnsw = with_hnsw && (dist == Distribution::Clustered || dist_arg == "uniform");
        run_suite(
            &dir,
            rows,
            dim,
            dist,
            nq,
            gate_queries,
            rerank_k,
            run_hnsw,
            cold_only,
        )?;
    }

    Ok(())
}
