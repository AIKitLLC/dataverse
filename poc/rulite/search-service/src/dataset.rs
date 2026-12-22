//! Deterministic Dataverse synthetic dataset generator (`splitmix64`) and
//! exact `f64` brute-force oracle for verification before timing.

use std::path::Path;
use std::time::Instant;

use rulite_vec::{
    AnnPersistStats, HnswConfig, HnswPersistStats, MetaFilter, Metric, MmapCollection,
    MmapVecStore, Predicate, QuantBuildMode, VecStore,
};

pub const COLLECTION_NAME: &str = "dataverse_datasets";
pub const RUL_SQLITE_REV: &str = "51e2ce9ec78bc003a97ba8c9ca7770ad9a7b92cf";
pub const DEFAULT_SEED: u64 = 0xD47A_5E75_0000_0001;
pub const NUM_COLLECTIONS: u64 = 8; // exact 12.5% per collection_id
pub const NUM_SUBJECTS: u64 = 16;
pub const MIN_PUB_YEAR: u64 = 2000;
pub const PUB_YEAR_SPAN: u64 = 26; // 2000..=2025
pub const NUM_CLUSTERS: usize = 64;
pub const CLUSTER_SIGMA: f64 = 0.25;

/// Vector distribution for synthetic Dataverse datasets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Distribution {
    /// Independent uniform components in `[-1, 1)` (worst-case intrinsic dimensionality).
    Uniform,
    /// Clustered Gaussian mixture around 64 topic centroids (realistic semantic embeddings).
    Clustered,
}

impl Distribution {
    pub fn as_str(self) -> &'static str {
        match self {
            Distribution::Uniform => "uniform",
            Distribution::Clustered => "clustered",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "uniform" => Ok(Distribution::Uniform),
            "clustered" => Ok(Distribution::Clustered),
            other => Err(format!(
                "unknown distribution {other:?} (expected 'uniform' or 'clustered')"
            )),
        }
    }
}

/// Pure `splitmix64` PRNG matching `rul-sqlite`'s deterministic benchmark discipline.
#[derive(Clone, Copy, Debug)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform `f64` in `(0, 1]` (safe for `ln()` in Box-Muller).
    #[inline]
    pub fn next_unit_open_zero(&mut self) -> f64 {
        let bits = self.next_u64() >> 11;
        ((bits as f64) + 1.0) / ((1u64 << 53) as f64 + 1.0)
    }

    /// Uniform `f32` in `[-1, 1)`.
    #[inline]
    pub fn next_signed_f32(&mut self) -> f32 {
        let u = (self.next_u64() >> 40) as f32 / ((1u32 << 24) as f32);
        2.0 * u - 1.0
    }

    /// Standard normal `N(0, 1)` pair via Box-Muller transform.
    #[inline]
    pub fn next_gaussian_pair(&mut self) -> (f64, f64) {
        let u1 = self.next_unit_open_zero();
        let u2 = self.next_unit_open_zero();
        let r = (-2.0 * u1.ln()).sqrt();
        let theta = std::f64::consts::TAU * u2;
        (r * theta.cos(), r * theta.sin())
    }
}

/// Deterministic Dataverse metadata record for a single synthetic dataset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RecordMeta {
    pub id: u64,
    pub collection_id: f64,
    pub subject_id: f64,
    pub pub_year: f64,
}

/// Format an internal 1-based record ID as a Dataverse DOI persistent identifier.
pub fn format_pid(id: u64) -> String {
    format!("doi:10.7910/DVN/{id:06}")
}

/// Deterministically generate metadata for row index `idx` (0-based, `id = idx + 1`).
///
/// `collection_id` is assigned `idx % 8` so filtering by any single collection
/// (`collection_id == c`) yields an exact 12.5% selectivity slice (12,500 / 100,000 rows).
pub fn record_meta(idx: usize, seed: u64) -> RecordMeta {
    let id = (idx as u64) + 1;
    let mut rng = SplitMix64::new(seed ^ id.wrapping_mul(0x517C_C1B7_2722_0A95));
    let collection_id = (idx as u64 % NUM_COLLECTIONS) as f64;
    let subject_id = (rng.next_u64() % NUM_SUBJECTS) as f64;
    let pub_year = (MIN_PUB_YEAR + (rng.next_u64() % PUB_YEAR_SPAN)) as f64;
    RecordMeta {
        id,
        collection_id,
        subject_id,
        pub_year,
    }
}

/// Precompute deterministic cluster centroids for [`Distribution::Clustered`].
pub fn cluster_centroids(dim: usize, seed: u64) -> Vec<Vec<f32>> {
    let mut out = Vec::with_capacity(NUM_CLUSTERS);
    for c in 0..NUM_CLUSTERS {
        let mut rng = SplitMix64::new(
            seed.wrapping_add(0xC105_7E12_0000_0000)
                .wrapping_add(c as u64),
        );
        let mut v = Vec::with_capacity(dim);
        for _ in 0..dim {
            v.push(rng.next_signed_f32());
        }
        out.push(v);
    }
    out
}

/// Deterministically generate vector for row `idx` (0-based).
pub fn generate_vector(
    idx: usize,
    dim: usize,
    dist: Distribution,
    seed: u64,
    centroids: Option<&[Vec<f32>]>,
) -> Vec<f32> {
    let id = (idx as u64) + 1;
    match dist {
        Distribution::Uniform => {
            let mut rng = SplitMix64::new(seed.wrapping_add(id));
            let mut v = Vec::with_capacity(dim);
            for _ in 0..dim {
                v.push(rng.next_signed_f32());
            }
            v
        }
        Distribution::Clustered => {
            let mut rng = SplitMix64::new(seed.wrapping_add(0x1000_0000).wrapping_add(id));
            let cluster = (rng.next_u64() as usize) % NUM_CLUSTERS;
            let owned_centroids;
            let table = match centroids {
                Some(c) => c,
                None => {
                    owned_centroids = cluster_centroids(dim, seed);
                    &owned_centroids
                }
            };
            let centroid = &table[cluster];
            let mut v = Vec::with_capacity(dim);
            let mut d = 0;
            while d < dim {
                let (g0, g1) = rng.next_gaussian_pair();
                v.push((centroid[d] as f64 + CLUSTER_SIGMA * g0) as f32);
                d += 1;
                if d < dim {
                    v.push((centroid[d] as f64 + CLUSTER_SIGMA * g1) as f32);
                    d += 1;
                }
            }
            v
        }
    }
}

/// Generate a deterministic query vector matching the dataset distribution.
pub fn generate_query_vector(
    query_idx: usize,
    dim: usize,
    dist: Distribution,
    seed: u64,
    centroids: Option<&[Vec<f32>]>,
) -> Vec<f32> {
    let qseed = seed
        .wrapping_add(0xCAFE_BABE_0000_0000)
        .wrapping_add(query_idx as u64);
    match dist {
        Distribution::Uniform => {
            let mut rng = SplitMix64::new(qseed);
            let mut v = Vec::with_capacity(dim);
            for _ in 0..dim {
                v.push(rng.next_signed_f32());
            }
            v
        }
        Distribution::Clustered => {
            let mut rng = SplitMix64::new(qseed);
            let cluster = (rng.next_u64() as usize) % NUM_CLUSTERS;
            let owned_centroids;
            let table = match centroids {
                Some(c) => c,
                None => {
                    owned_centroids = cluster_centroids(dim, seed);
                    &owned_centroids
                }
            };
            let centroid = &table[cluster];
            let mut v = Vec::with_capacity(dim);
            let mut d = 0;
            while d < dim {
                let (g0, g1) = rng.next_gaussian_pair();
                v.push((centroid[d] as f64 + (CLUSTER_SIGMA * 0.85) * g0) as f32);
                d += 1;
                if d < dim {
                    v.push((centroid[d] as f64 + (CLUSTER_SIGMA * 0.85) * g1) as f32);
                    d += 1;
                }
            }
            v
        }
    }
}

/// Normative exact `f64` distance matching `rulite-index` (`vector.rs`) bit-for-bit.
pub fn exact_distance(metric: Metric, a: &[f32], b: &[f32]) -> f64 {
    match metric {
        Metric::L2Squared => {
            let mut acc = 0.0f64;
            for d in 0..a.len() {
                let diff = a[d] as f64 - b[d] as f64;
                acc += diff * diff;
            }
            acc
        }
        Metric::Cosine => {
            let (mut dot, mut na, mut nb) = (0.0f64, 0.0f64, 0.0f64);
            for d in 0..a.len() {
                let (x, y) = (a[d] as f64, b[d] as f64);
                dot += x * y;
                na += x * x;
                nb += y * y;
            }
            if na == 0.0 || nb == 0.0 {
                1.0
            } else {
                1.0 - dot / (na.sqrt() * nb.sqrt())
            }
        }
    }
}

/// Evaluate a slice of [`MetaFilter`] predicates against one [`RecordMeta`].
pub fn matches_filters(meta: &RecordMeta, filters: &[MetaFilter]) -> bool {
    for f in filters {
        let v = match f.column.as_str() {
            "collection_id" => meta.collection_id,
            "subject_id" => meta.subject_id,
            "pub_year" => meta.pub_year,
            _ => return false,
        };
        let ok = match f.pred {
            Predicate::Gt => v > f.threshold,
            Predicate::Lt => v < f.threshold,
            Predicate::Eq => v == f.threshold,
            Predicate::Ge => v >= f.threshold,
            Predicate::Le => v <= f.threshold,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Brute-force reference oracle over independently generated vectors & metadata.
/// Returns top-`k` `(id, exact_f64_distance)` sorted by `(distance ascending, id ascending)`.
#[allow(clippy::too_many_arguments)]
pub fn brute_force_oracle(
    rows: usize,
    dim: usize,
    dist: Distribution,
    metric: Metric,
    seed: u64,
    query: &[f32],
    k: usize,
    filters: &[MetaFilter],
) -> Vec<(u64, f64)> {
    let centroids = (dist == Distribution::Clustered).then(|| cluster_centroids(dim, seed));
    let mut scored: Vec<(u64, f64)> = Vec::with_capacity(rows);
    for idx in 0..rows {
        let meta = record_meta(idx, seed);
        if !filters.is_empty() && !matches_filters(&meta, filters) {
            continue;
        }
        let v = generate_vector(idx, dim, dist, seed, centroids.as_deref());
        let d = exact_distance(metric, &v, query);
        scored.push((meta.id, d));
    }
    scored.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    scored.truncate(k);
    scored
}

/// Build stats returned by [`build_and_persist_store`].
#[derive(Clone, Debug)]
pub struct BuildReport {
    pub rows: usize,
    pub dim: usize,
    pub dist: Distribution,
    pub ingest_flush_ms: f64,
    pub sq8_persist: AnnPersistStats,
    pub hnsw_persist: Option<HnswPersistStats>,
    pub total_ms: f64,
}

/// Build a fresh `rulite-vec` store at `dir`, flush all synthetic records, and
/// persist the `RULQ1` SQ8 sidecar (plus optional `RULH1` HNSW sidecar).
pub fn build_and_persist_store(
    dir: &Path,
    rows: usize,
    dim: usize,
    dist: Distribution,
    metric: Metric,
    seed: u64,
    build_hnsw: bool,
) -> Result<BuildReport, Box<dyn std::error::Error + Send + Sync>> {
    let t_total = Instant::now();
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    std::fs::create_dir_all(dir)?;

    let t_ingest = Instant::now();
    {
        let mut store = VecStore::open(dir)?;
        let col = store.create_collection(
            COLLECTION_NAME,
            dim,
            metric,
            &["collection_id", "subject_id", "pub_year"],
        )?;
        let centroids = (dist == Distribution::Clustered).then(|| cluster_centroids(dim, seed));
        for idx in 0..rows {
            let meta = record_meta(idx, seed);
            let vec = generate_vector(idx, dim, dist, seed, centroids.as_deref());
            col.insert(
                meta.id,
                &vec,
                &[meta.collection_id, meta.subject_id, meta.pub_year],
            )?;
        }
        col.flush()?;
    }
    let ingest_flush_ms = t_ingest.elapsed().as_secs_f64() * 1000.0;

    let mstore = VecStore::open_mmap(dir)?;
    let mcol = mstore
        .collection(COLLECTION_NAME)
        .ok_or_else(|| rulite_vec::VecError::UnknownCollection(COLLECTION_NAME.into()))?;
    let sq8_persist = mcol.persist_ann(QuantBuildMode::Sq8Only)?;
    let hnsw_persist = if build_hnsw {
        Some(mcol.persist_hnsw(HnswConfig::default())?)
    } else {
        None
    };

    Ok(BuildReport {
        rows,
        dim,
        dist,
        ingest_flush_ms,
        sq8_persist,
        hnsw_persist,
        total_ms: t_total.elapsed().as_secs_f64() * 1000.0,
    })
}

/// Open an existing `rulite-vec` store in zero-copy mmap mode and load persisted
/// `RULQ1` SQ8 (and optional `RULH1` HNSW) sidecars, returning cold-load telemetry.
pub struct OpenedIndex {
    pub store: MmapVecStore,
    collection: std::sync::Arc<MmapCollection>,
    pub cold_load_ms: f64,
    pub sq8_mapped: bool,
    pub hnsw_loaded: bool,
}

impl OpenedIndex {
    pub fn collection(&self) -> Result<&MmapCollection, rulite_vec::VecError> {
        Ok(self.collection.as_ref())
    }
}

pub fn open_mmap_index(
    dir: &Path,
    load_hnsw: bool,
) -> Result<OpenedIndex, Box<dyn std::error::Error + Send + Sync>> {
    let t0 = Instant::now();
    let store = VecStore::open_mmap(dir)?;
    let collection = store
        .collection(COLLECTION_NAME)
        .ok_or_else(|| rulite_vec::VecError::UnknownCollection(COLLECTION_NAME.into()))?;
    let ann_stats = collection.open_or_build_ann(QuantBuildMode::Sq8Only)?;
    let hnsw_loaded = if load_hnsw {
        collection.load_persisted_hnsw()?.is_some()
    } else {
        false
    };
    let cold_load_ms = t0.elapsed().as_secs_f64() * 1000.0;
    Ok(OpenedIndex {
        store,
        collection,
        cold_load_ms,
        sq8_mapped: ann_stats.is_mapped,
        hnsw_loaded,
    })
}
