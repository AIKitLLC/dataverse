//! PoC 1A: External semantic / hybrid search service for Harvard Dataverse
//! powered by `rulite-vec` (`MmapCollection` + persisted `RULQ1` SQ8 sidecar +
//! optional `RULH1` HNSW sidecar, with exact `f64` reranking).

#![forbid(unsafe_code)]

pub mod dataset;
pub mod embed;
pub mod server;
