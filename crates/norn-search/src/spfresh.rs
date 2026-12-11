//! Pure-Rust SPFresh/SPANN-style posting-list ANN vector index with LIRE
//! split/merge maintenance and strict [`AllowedSet`] pre-filtering.
//!
//! Designed with zero `unsafe`, deterministic seeding (no ambient RNG), and
//! serializable posting lists suited for `object_store` segments and Rivet
//! Actors.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{AllowedSet, DocId, SearchError, SearchHit};

/// Configuration controlling SPFresh posting splits and search probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpFreshConfig {
    /// Expected vector dimensionality.
    pub dimension: usize,
    /// Maximum entries in a single posting list before LIRE splits it into two.
    pub max_posting_size: usize,
    /// Minimum entries in a posting list before LIRE merges it into a neighbor.
    pub min_posting_size: usize,
    /// Number of nearest centroids probed at query time.
    pub nprobe: usize,
}

impl SpFreshConfig {
    /// Creates a sensible default SPFresh configuration for `dimension`.
    #[must_use]
    pub fn new(dimension: usize) -> Self {
        Self {
            dimension,
            max_posting_size: 64,
            min_posting_size: 8,
            nprobe: 4,
        }
    }
}

/// A single vector entry stored inside a centroid's posting list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VectorEntry {
    /// Document ID represented by this vector.
    pub doc_id: DocId,
    /// Unit-normalized embedding vector.
    pub vector: Vec<f32>,
}

/// A centroid and its assigned posting list of vectors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PostingList {
    /// Centroid coordinates (unit-normalized).
    pub centroid: Vec<f32>,
    /// Assigned document vectors.
    pub entries: Vec<VectorEntry>,
}

/// Pure-Rust SPFresh/SPANN posting-list ANN index.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpFreshIndex {
    config: SpFreshConfig,
    postings: Vec<PostingList>,
    doc_posting: BTreeMap<DocId, usize>,
}

impl SpFreshIndex {
    /// Creates an empty SPFresh index for `config`.
    ///
    /// # Errors
    /// Returns [`SearchError::ZeroDimension`] if `config.dimension == 0`.
    pub fn new(config: SpFreshConfig) -> Result<Self, SearchError> {
        if config.dimension == 0 {
            return Err(SearchError::ZeroDimension);
        }
        Ok(Self {
            config,
            postings: Vec::new(),
            doc_posting: BTreeMap::new(),
        })
    }

    /// Inserts or replaces a vector for `doc_id`, triggering an online LIRE
    /// posting split if the target posting exceeds `max_posting_size`.
    ///
    /// # Errors
    /// Returns [`SearchError::DimensionMismatch`] if `vector.len() != dimension`.
    pub fn insert(&mut self, doc_id: DocId, vector: &[f32]) -> Result<(), SearchError> {
        if vector.len() != self.config.dimension {
            return Err(SearchError::DimensionMismatch {
                expected: self.config.dimension,
                actual: vector.len(),
            });
        }
        let normalized = normalize(vector);

        if let Some(old_idx) = self.doc_posting.remove(&doc_id)
            && let Some(old_posting) = self.postings.get_mut(old_idx)
        {
            old_posting.entries.retain(|entry| entry.doc_id != doc_id);
        }

        if self.postings.is_empty() {
            self.postings.push(PostingList {
                centroid: normalized.clone(),
                entries: vec![VectorEntry {
                    doc_id,
                    vector: normalized,
                }],
            });
            self.doc_posting.insert(doc_id, 0);
            return Ok(());
        }

        let target_idx = self.nearest_centroid_index(&normalized).unwrap_or(0);
        let should_split = if let Some(posting) = self.postings.get_mut(target_idx) {
            posting.entries.push(VectorEntry {
                doc_id,
                vector: normalized,
            });
            self.doc_posting.insert(doc_id, target_idx);
            recompute_centroid(posting, self.config.dimension);
            posting.entries.len() > self.config.max_posting_size
        } else {
            false
        };

        if should_split {
            self.split_posting(target_idx);
            self.rebuild_doc_posting();
        }
        Ok(())
    }

    /// Deletes `doc_id` from the index, merging underfull postings into their
    /// nearest sibling centroid (LIRE merge/reassign).
    pub fn delete(&mut self, doc_id: DocId) {
        let Some(idx) = self.doc_posting.remove(&doc_id) else {
            return;
        };
        let underfull = if let Some(posting) = self.postings.get_mut(idx) {
            posting.entries.retain(|entry| entry.doc_id != doc_id);
            if !posting.entries.is_empty() {
                recompute_centroid(posting, self.config.dimension);
            }
            posting.entries.len() < self.config.min_posting_size
        } else {
            false
        };

        if underfull && self.postings.len() > 1 {
            self.merge_posting(idx);
            self.rebuild_doc_posting();
        } else if self.postings.get(idx).is_some_and(|p| p.entries.is_empty()) {
            self.postings.swap_remove(idx);
            self.rebuild_doc_posting();
        }
    }

    /// Searches for the top `top_k` nearest vectors by cosine similarity,
    /// strictly pre-filtering candidates through `allowed`.
    ///
    /// # Errors
    /// Returns [`SearchError::DimensionMismatch`] if `query.len() != dimension`.
    pub fn search(
        &self,
        query: &[f32],
        top_k: usize,
        allowed: &AllowedSet,
        doc_keys: &[String],
    ) -> Result<Vec<SearchHit>, SearchError> {
        if query.len() != self.config.dimension {
            return Err(SearchError::DimensionMismatch {
                expected: self.config.dimension,
                actual: query.len(),
            });
        }
        if top_k == 0 || allowed.is_empty() || self.postings.is_empty() {
            return Ok(Vec::new());
        }

        let q = normalize(query);
        let mut centroid_scores: Vec<(usize, f64)> = self
            .postings
            .iter()
            .enumerate()
            .map(|(idx, posting)| (idx, dot(&q, &posting.centroid)))
            .collect();
        centroid_scores.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });

        let probe_limit = self.config.nprobe.max(1).min(centroid_scores.len());
        let mut hits: Vec<SearchHit> = Vec::new();
        for &(posting_idx, _) in centroid_scores.iter().take(probe_limit) {
            let Some(posting) = self.postings.get(posting_idx) else {
                continue;
            };
            for entry in &posting.entries {
                if !allowed.permits(entry.doc_id) {
                    continue;
                }
                let Some(doc_idx) = usize::try_from(entry.doc_id).ok() else {
                    continue;
                };
                let Some(key) = doc_keys.get(doc_idx) else {
                    continue;
                };
                hits.push(SearchHit {
                    doc_id: entry.doc_id,
                    key: key.clone(),
                    score: dot(&q, &entry.vector),
                });
            }
        }

        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(Ordering::Equal)
                .then_with(|| a.doc_id.cmp(&b.doc_id))
        });
        hits.truncate(top_k);
        Ok(hits)
    }

    /// Number of centroid posting lists currently maintained.
    #[must_use]
    pub fn posting_count(&self) -> usize {
        self.postings.len()
    }

    /// Total number of vectors currently indexed across all postings.
    #[must_use]
    pub fn vector_count(&self) -> usize {
        self.postings.iter().fold(0_usize, |acc, posting| {
            acc.saturating_add(posting.entries.len())
        })
    }

    /// Configured index dimension.
    #[must_use]
    pub fn dimension(&self) -> usize {
        self.config.dimension
    }

    fn nearest_centroid_index(&self, target: &[f32]) -> Option<usize> {
        let mut best_idx: Option<usize> = None;
        let mut best_sim = f64::NEG_INFINITY;
        for (idx, posting) in self.postings.iter().enumerate() {
            let sim = dot(target, &posting.centroid);
            if sim > best_sim {
                best_sim = sim;
                best_idx = Some(idx);
            }
        }
        best_idx
    }

    /// Deterministic 2-means split (farthest-pair seeding + 4 Lloyd steps).
    fn split_posting(&mut self, posting_idx: usize) {
        if posting_idx >= self.postings.len() {
            return;
        }
        let posting = self.postings.swap_remove(posting_idx);
        if posting.entries.len() < 2 {
            self.postings.push(posting);
            return;
        }

        let seed_a = posting
            .entries
            .iter()
            .min_by(|lhs, rhs| {
                dot(&lhs.vector, &posting.centroid)
                    .partial_cmp(&dot(&rhs.vector, &posting.centroid))
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| lhs.doc_id.cmp(&rhs.doc_id))
            })
            .map_or_else(|| posting.centroid.clone(), |entry| entry.vector.clone());

        let seed_b = posting
            .entries
            .iter()
            .min_by(|lhs, rhs| {
                dot(&lhs.vector, &seed_a)
                    .partial_cmp(&dot(&rhs.vector, &seed_a))
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| lhs.doc_id.cmp(&rhs.doc_id))
            })
            .map_or_else(|| posting.centroid.clone(), |entry| entry.vector.clone());

        let mut centroid_a = seed_a;
        let mut centroid_b = seed_b;
        let mut left: Vec<VectorEntry> = Vec::new();
        let mut right: Vec<VectorEntry> = Vec::new();

        for _ in 0..4 {
            left.clear();
            right.clear();
            for entry in &posting.entries {
                if dot(&entry.vector, &centroid_a) >= dot(&entry.vector, &centroid_b) {
                    left.push(entry.clone());
                } else {
                    right.push(entry.clone());
                }
            }
            if left.is_empty() || right.is_empty() {
                break;
            }
            centroid_a = mean_normalized(&left, self.config.dimension);
            centroid_b = mean_normalized(&right, self.config.dimension);
        }

        if left.is_empty() || right.is_empty() {
            let mid = posting.entries.len() / 2;
            let mut entries = posting.entries;
            let second = entries.split_off(mid);
            centroid_a = mean_normalized(&entries, self.config.dimension);
            centroid_b = mean_normalized(&second, self.config.dimension);
            self.postings.push(PostingList {
                centroid: centroid_a,
                entries,
            });
            self.postings.push(PostingList {
                centroid: centroid_b,
                entries: second,
            });
            return;
        }

        self.postings.push(PostingList {
            centroid: centroid_a,
            entries: left,
        });
        self.postings.push(PostingList {
            centroid: centroid_b,
            entries: right,
        });
    }

    /// Reassigns entries from an underfull posting to their nearest remaining
    /// centroids (LIRE merge).
    fn merge_posting(&mut self, posting_idx: usize) {
        if posting_idx >= self.postings.len() || self.postings.len() <= 1 {
            return;
        }
        let orphan = self.postings.swap_remove(posting_idx);
        for entry in orphan.entries {
            let target_idx = self.nearest_centroid_index(&entry.vector).unwrap_or(0);
            if let Some(target) = self.postings.get_mut(target_idx) {
                target.entries.push(entry);
                recompute_centroid(target, self.config.dimension);
            }
        }
    }

    fn rebuild_doc_posting(&mut self) {
        self.doc_posting.clear();
        for (idx, posting) in self.postings.iter().enumerate() {
            for entry in &posting.entries {
                self.doc_posting.insert(entry.doc_id, idx);
            }
        }
    }
}

fn dot(a: &[f32], b: &[f32]) -> f64 {
    a.iter().zip(b.iter()).fold(0.0_f64, |acc, (lhs, rhs)| {
        acc + f64::from(*lhs) * f64::from(*rhs)
    })
}

fn normalize(v: &[f32]) -> Vec<f32> {
    let norm = v.iter().fold(0.0_f32, |acc, &x| acc + x * x).sqrt();
    if norm <= f32::EPSILON {
        return v.to_vec();
    }
    let scale = 1.0_f32 / norm;
    v.iter().map(|&x| x * scale).collect()
}

fn recompute_centroid(posting: &mut PostingList, dimension: usize) {
    if !posting.entries.is_empty() {
        posting.centroid = mean_normalized(&posting.entries, dimension);
    }
}

fn mean_normalized(entries: &[VectorEntry], dimension: usize) -> Vec<f32> {
    let mut sum = vec![0.0_f32; dimension];
    for entry in entries {
        for (acc, &val) in sum.iter_mut().zip(entry.vector.iter()) {
            *acc += val;
        }
    }
    normalize(&sum)
}
