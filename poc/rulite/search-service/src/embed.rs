//! Deterministic text-to-vector hash-embedder (**PoC placeholder**).
//!
//! This module exists solely so `GET /search?q=<text>` and text-only
//! `POST /search` requests work deterministically in CI and offline environments
//! without a GPU or external embedding API. In production Dataverse deployments,
//! replace [`hash_embed_text`] with a real dense text encoder (e.g., BGE, E5,
//! Nomic, or a hosted embedding service) producing vectors in the same space as
//! the indexed dataset embeddings.

use crate::dataset::SplitMix64;

/// Deterministically map a UTF-8 query string to a `dim`-dimensional unit-norm
/// `f32` vector using signed feature hashing over lowercase tokens and character
/// trigrams.
///
/// **PoC placeholder:** preserves exact lexical determinism without semantic
/// generalization across synonyms.
pub fn hash_embed_text(text: &str, dim: usize) -> Vec<f32> {
    let mut acc = vec![0.0f64; dim];
    if dim == 0 {
        return Vec::new();
    }

    let normalized = text.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        acc[0] = 1.0;
        return acc.into_iter().map(|v| v as f32).collect();
    }

    // Whole-word token features (higher weight)
    for token in normalized
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
    {
        accumulate_feature(&mut acc, token.as_bytes(), 1.0);
        // Character trigrams for partial morphological overlap
        let bytes = token.as_bytes();
        if bytes.len() >= 3 {
            for win in bytes.windows(3) {
                accumulate_feature(&mut acc, win, 0.35);
            }
        }
    }

    // Fallback if input contained only punctuation
    let norm_sq: f64 = acc.iter().map(|x| x * x).sum();
    if norm_sq == 0.0 {
        accumulate_feature(&mut acc, normalized.as_bytes(), 1.0);
    }

    let norm = acc.iter().map(|x| x * x).sum::<f64>().sqrt();
    if norm == 0.0 {
        acc[0] = 1.0;
        return acc.into_iter().map(|v| v as f32).collect();
    }
    acc.into_iter().map(|x| (x / norm) as f32).collect()
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01B3);
    }
    h
}

fn accumulate_feature(acc: &mut [f64], bytes: &[u8], weight: f64) {
    let dim = acc.len();
    let mut rng = SplitMix64::new(fnv1a_64(bytes));
    // Project each feature onto 4 sparse signed coordinates
    for _ in 0..4 {
        let h = rng.next_u64();
        let idx = (h as usize) % dim;
        let sign = if (h >> 63) == 0 { 1.0 } else { -1.0 };
        acc[idx] += sign * weight;
    }
}
