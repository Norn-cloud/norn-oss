//! Deterministic pure-Rust metric and cosine VP-Tree vector index with `i8`
//! scalar quantization for compact disk/memory storage (`#27`).
//!
//! Uses unit-sphere chord distance `sqrt(2 * (1 - cos_sim))` internally for
//! [`DistanceMetric::Cosine`] so VP-Tree triangle-inequality pruning is
//! mathematically exact while returning standard cosine distance `1 - cos_sim`.
//! All index construction and tie-breaking are strictly deterministic by `id`
//! with zero random number generation.
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies,
//! `wasm32-unknown-unknown` compatible.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::JsonValue;

use super::{EntityResolutionError, canonical_value, normalize_float};

const LEAF_CAPACITY: usize = 8;
const QUANT_MAX: f64 = 127.0;
const NORM_EPS: f64 = 1e-15;

/// Distance metric supported by [`VectorIndex`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DistanceMetric {
    /// Cosine distance `1.0 - cos_sim` in `[0.0, 2.0]`.
    Cosine,
    /// Euclidean `L2` distance `sqrt(sum_i((a_i - b_i)^2))`.
    L2,
}

impl DistanceMetric {
    /// Canonical wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cosine => "cosine",
            Self::L2 => "l2",
        }
    }
}

/// Vector storage precision mode for [`VectorIndex`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QuantizationMode {
    /// Full IEEE-754 `f64` coordinate storage.
    FullPrecision,
    /// Symmetric per-vector `i8` scalar quantization with one `f64` scale factor.
    ScalarI8,
}

impl QuantizationMode {
    /// Canonical wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FullPrecision => "full_precision",
            Self::ScalarI8 => "scalar_i8",
        }
    }
}

/// Input vector entry inserted into a [`VectorIndex`].
#[derive(Debug, Clone, PartialEq)]
pub struct VectorEntry {
    /// Unique stable identifier for this vector.
    pub id: String,
    /// Finite vector coordinates.
    pub values: Vec<f64>,
}

impl VectorEntry {
    /// Construct a [`VectorEntry`] from an identifier and coordinate vector.
    #[must_use]
    pub fn new(id: impl Into<String>, values: Vec<f64>) -> Self {
        Self {
            id: id.into(),
            values,
        }
    }
}

/// Ranked nearest-neighbor hit returned by [`VectorIndex`].
#[derive(Debug, Clone, PartialEq)]
pub struct VectorSearchHit {
    /// Matched vector identifier.
    pub id: String,
    /// Distance under the index's [`DistanceMetric`] (smaller is closer).
    pub distance: f64,
    /// Monotonic similarity score (`cos_sim` for `Cosine`, `1 / (1 + d)` for `L2`).
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq)]
enum StoredCoords {
    Full(Vec<f64>),
    QuantizedI8 { scale: f64, values: Vec<i8> },
}

#[derive(Debug, Clone, PartialEq)]
struct IndexedPoint {
    id: String,
    coords: StoredCoords,
    norm: f64,
}

#[derive(Debug, Clone, PartialEq)]
enum VpNode {
    Leaf {
        point_indices: Vec<usize>,
    },
    Internal {
        vantage_idx: usize,
        radius: f64,
        inside: Option<usize>,
        outside: Option<usize>,
    },
}

/// Deterministic VP-Tree vector index supporting exact top-`k` and budgeted
/// approximate nearest-neighbor (`ANN`) search with optional `i8` scalar
/// quantization.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorIndex {
    metric: DistanceMetric,
    quantization: QuantizationMode,
    dimension: usize,
    points: Vec<IndexedPoint>,
    nodes: Vec<VpNode>,
    root: Option<usize>,
}

impl VectorIndex {
    /// Build a deterministic [`VectorIndex`] from `entries`.
    ///
    /// Entries are sorted by `id` before tree construction so output and
    /// search results are completely independent of input ordering.
    pub fn build(
        entries: &[VectorEntry],
        metric: DistanceMetric,
        quantization: QuantizationMode,
    ) -> Result<Self, EntityResolutionError> {
        if entries.is_empty() {
            return Err(EntityResolutionError::InsufficientInput(
                "at least one VectorEntry is required to build VectorIndex".to_owned(),
            ));
        }

        let dimension = entries.first().map_or(0, |entry| entry.values.len());
        if dimension == 0 {
            return Err(EntityResolutionError::InvalidParameter(
                "vector dimension must be >= 1".to_owned(),
            ));
        }

        let mut seen = BTreeSet::new();
        let mut sorted_entries: Vec<&VectorEntry> = Vec::with_capacity(entries.len());
        for entry in entries {
            if entry.id.trim().is_empty() {
                return Err(EntityResolutionError::EmptyIdentifier("vector.id"));
            }
            if !seen.insert(entry.id.as_str()) {
                return Err(EntityResolutionError::DuplicateId(entry.id.clone()));
            }
            if entry.values.len() != dimension {
                return Err(EntityResolutionError::DimensionMismatch {
                    expected: dimension,
                    actual: entry.values.len(),
                });
            }
            for &coord in &entry.values {
                if !coord.is_finite() {
                    return Err(EntityResolutionError::InvalidParameter(format!(
                        "vector `{}` contains non-finite coordinate",
                        entry.id
                    )));
                }
            }
            sorted_entries.push(entry);
        }
        sorted_entries.sort_by(|a, b| a.id.cmp(&b.id));

        let points: Vec<IndexedPoint> = sorted_entries
            .into_iter()
            .map(|entry| encode_point(&entry.id, &entry.values, quantization))
            .collect();

        let mut index = Self {
            metric,
            quantization,
            dimension,
            points,
            nodes: Vec::new(),
            root: None,
        };
        let all_indices: Vec<usize> = (0..index.points.len()).collect();
        index.root = index.build_subtree(all_indices);
        Ok(index)
    }

    /// Number of indexed vectors.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.points.len()
    }

    /// Whether the index holds zero vectors.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Vector coordinate dimensionality.
    #[must_use]
    pub const fn dimension(&self) -> usize {
        self.dimension
    }

    /// Distance metric enforced by this index.
    #[must_use]
    pub const fn metric(&self) -> DistanceMetric {
        self.metric
    }

    /// Storage quantization mode used by this index.
    #[must_use]
    pub const fn quantization(&self) -> QuantizationMode {
        self.quantization
    }

    /// Estimate coordinate storage footprint in bytes (excluding ID strings).
    #[must_use]
    pub fn storage_bytes_estimate(&self) -> usize {
        let per_vec = match self.quantization {
            QuantizationMode::FullPrecision => self.dimension.saturating_mul(8),
            QuantizationMode::ScalarI8 => self.dimension.saturating_add(8),
        };
        self.points.len().saturating_mul(per_vec)
    }

    /// Exact deterministic top-`k` nearest-neighbor search using VP-Tree
    /// triangle-inequality pruning and deterministic tie-breaking by `id`.
    pub fn search_exact(
        &self,
        query: &[f64],
        k: usize,
    ) -> Result<Vec<VectorSearchHit>, EntityResolutionError> {
        let query_norm = validate_query(query, self.dimension)?;
        if k == 0 {
            return Ok(Vec::new());
        }
        let Some(root_idx) = self.root else {
            return Ok(Vec::new());
        };

        let mut best: Vec<RankedCandidate> = Vec::new();
        self.search_exact_node(root_idx, query, query_norm, k, &mut best);
        Ok(self.finalize_hits(best))
    }

    /// Budgeted deterministic best-first ANN search over the VP-Tree, stopping
    /// once `max_distance_evals` distance evaluations are consumed.
    pub fn search_ann(
        &self,
        query: &[f64],
        k: usize,
        max_distance_evals: usize,
    ) -> Result<Vec<VectorSearchHit>, EntityResolutionError> {
        let query_norm = validate_query(query, self.dimension)?;
        if k == 0 || max_distance_evals == 0 {
            return Ok(Vec::new());
        }
        let Some(root_idx) = self.root else {
            return Ok(Vec::new());
        };

        let mut best: Vec<RankedCandidate> = Vec::new();
        let mut queue: BTreeSet<FrontierNode> = BTreeSet::new();
        queue.insert(FrontierNode {
            lower_bound: 0.0,
            node_idx: root_idx,
        });
        let mut evals = 0_usize;

        while let Some(entry) = queue.pop_first() {
            if evals >= max_distance_evals {
                break;
            }
            if best.len() >= k
                && let Some(worst) = best.last()
                && entry.lower_bound > worst.metric_dist + NORM_EPS
            {
                break;
            }

            let Some(node) = self.nodes.get(entry.node_idx) else {
                continue;
            };
            match node {
                VpNode::Leaf { point_indices } => {
                    for &pt_idx in point_indices {
                        if evals >= max_distance_evals {
                            break;
                        }
                        evals = evals.saturating_add(1);
                        self.consider_point(pt_idx, query, query_norm, k, &mut best);
                    }
                }
                VpNode::Internal {
                    vantage_idx,
                    radius,
                    inside,
                    outside,
                } => {
                    evals = evals.saturating_add(1);
                    let dist = self.consider_point(*vantage_idx, query, query_norm, k, &mut best);
                    if let Some(in_idx) = *inside {
                        let lb = (dist - *radius).max(0.0);
                        queue.insert(FrontierNode {
                            lower_bound: lb,
                            node_idx: in_idx,
                        });
                    }
                    if let Some(out_idx) = *outside {
                        let lb = (*radius - dist).max(0.0);
                        queue.insert(FrontierNode {
                            lower_bound: lb,
                            node_idx: out_idx,
                        });
                    }
                }
            }
        }

        Ok(self.finalize_hits(best))
    }

    /// Serialize index metadata and deterministic point summary into [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        let mut obj = BTreeMap::new();
        obj.insert(
            "metric".to_owned(),
            JsonValue::String(self.metric.as_str().to_owned()),
        );
        obj.insert(
            "quantization".to_owned(),
            JsonValue::String(self.quantization.as_str().to_owned()),
        );
        obj.insert(
            "dimension".to_owned(),
            JsonValue::String(self.dimension.to_string()),
        );
        obj.insert(
            "vectorCount".to_owned(),
            JsonValue::String(self.points.len().to_string()),
        );
        obj.insert(
            "storageBytesEstimate".to_owned(),
            JsonValue::String(self.storage_bytes_estimate().to_string()),
        );
        JsonValue::Object(obj)
    }

    fn build_subtree(&mut self, mut indices: Vec<usize>) -> Option<usize> {
        if indices.is_empty() {
            return None;
        }
        if indices.len() <= LEAF_CAPACITY {
            let node_idx = self.nodes.len();
            self.nodes.push(VpNode::Leaf {
                point_indices: indices,
            });
            return Some(node_idx);
        }

        let vantage_idx = indices.remove(0);
        let mut scored: Vec<(f64, usize)> = indices
            .into_iter()
            .map(|idx| (self.metric_distance_between(vantage_idx, idx), idx))
            .collect();
        scored.sort_by(|a, b| {
            a.0.total_cmp(&b.0).then_with(|| {
                let id_a = self.points.get(a.1).map_or("", |p| p.id.as_str());
                let id_b = self.points.get(b.1).map_or("", |p| p.id.as_str());
                id_a.cmp(id_b)
            })
        });

        let mid = scored.len().checked_div(2).unwrap_or(0);
        let radius = scored.get(mid).map_or(0.0, |entry| entry.0);
        let mut inside_indices = Vec::with_capacity(mid);
        let mut outside_indices = Vec::with_capacity(scored.len().saturating_sub(mid));
        for (pos, (_, idx)) in scored.into_iter().enumerate() {
            if pos < mid {
                inside_indices.push(idx);
            } else {
                outside_indices.push(idx);
            }
        }

        let node_idx = self.nodes.len();
        self.nodes.push(VpNode::Internal {
            vantage_idx,
            radius,
            inside: None,
            outside: None,
        });
        let inside = self.build_subtree(inside_indices);
        let outside = self.build_subtree(outside_indices);
        if let Some(VpNode::Internal {
            inside: in_slot,
            outside: out_slot,
            ..
        }) = self.nodes.get_mut(node_idx)
        {
            *in_slot = inside;
            *out_slot = outside;
        }
        Some(node_idx)
    }

    fn search_exact_node(
        &self,
        node_idx: usize,
        query: &[f64],
        query_norm: f64,
        k: usize,
        best: &mut Vec<RankedCandidate>,
    ) {
        let Some(node) = self.nodes.get(node_idx) else {
            return;
        };
        match node {
            VpNode::Leaf { point_indices } => {
                for &pt_idx in point_indices {
                    self.consider_point(pt_idx, query, query_norm, k, best);
                }
            }
            VpNode::Internal {
                vantage_idx,
                radius,
                inside,
                outside,
            } => {
                let dist = self.consider_point(*vantage_idx, query, query_norm, k, best);
                let visit_inside_first = dist <= *radius;
                let (first, second) = if visit_inside_first {
                    (*inside, *outside)
                } else {
                    (*outside, *inside)
                };

                if let Some(child) = first {
                    self.search_exact_node(child, query, query_norm, k, best);
                }
                if let Some(child) = second {
                    let tau = if best.len() < k {
                        f64::INFINITY
                    } else {
                        best.last().map_or(f64::INFINITY, |c| c.metric_dist)
                    };
                    let boundary_gap = (dist - *radius).abs();
                    if boundary_gap <= tau + NORM_EPS {
                        self.search_exact_node(child, query, query_norm, k, best);
                    }
                }
            }
        }
    }

    fn consider_point(
        &self,
        pt_idx: usize,
        query: &[f64],
        query_norm: f64,
        k: usize,
        best: &mut Vec<RankedCandidate>,
    ) -> f64 {
        let Some(point) = self.points.get(pt_idx) else {
            return f64::INFINITY;
        };
        let metric_dist = metric_distance_query(point, query, query_norm, self.metric);
        let candidate = RankedCandidate {
            metric_dist,
            point_idx: pt_idx,
        };
        let should_insert = best.len() < k
            || best
                .last()
                .is_none_or(|worst| compare_candidates(&candidate, worst, &self.points).is_lt());
        if should_insert {
            best.push(candidate);
            best.sort_by(|a, b| compare_candidates(a, b, &self.points));
            if best.len() > k {
                best.truncate(k);
            }
        }
        metric_dist
    }

    fn metric_distance_between(&self, idx_a: usize, idx_b: usize) -> f64 {
        let (Some(a), Some(b)) = (self.points.get(idx_a), self.points.get(idx_b)) else {
            return 0.0;
        };
        match self.metric {
            DistanceMetric::L2 => l2_between_points(a, b),
            DistanceMetric::Cosine => {
                let cos_sim = cosine_between_points(a, b);
                chord_distance_from_cosine(cos_sim, a.norm, b.norm)
            }
        }
    }

    fn finalize_hits(&self, best: Vec<RankedCandidate>) -> Vec<VectorSearchHit> {
        let mut hits = Vec::with_capacity(best.len());
        for cand in best {
            let Some(point) = self.points.get(cand.point_idx) else {
                continue;
            };
            let (distance, score) = match self.metric {
                DistanceMetric::L2 => {
                    let d = canonical_value(cand.metric_dist);
                    let s = canonical_value(1.0 / (1.0 + d));
                    (d, s)
                }
                DistanceMetric::Cosine => {
                    let cos_dist = (0.5 * cand.metric_dist * cand.metric_dist).clamp(0.0, 2.0);
                    let cos_sim = (1.0 - cos_dist).clamp(-1.0, 1.0);
                    (canonical_value(cos_dist), canonical_value(cos_sim))
                }
            };
            hits.push(VectorSearchHit {
                id: point.id.clone(),
                distance,
                score,
            });
        }
        hits.sort_by(|a, b| {
            a.distance
                .total_cmp(&b.distance)
                .then_with(|| a.id.cmp(&b.id))
        });
        hits
    }
}

#[derive(Debug, Clone, Copy)]
struct RankedCandidate {
    metric_dist: f64,
    point_idx: usize,
}

#[derive(Debug, Clone, Copy)]
struct FrontierNode {
    lower_bound: f64,
    node_idx: usize,
}

impl PartialEq for FrontierNode {
    fn eq(&self, other: &Self) -> bool {
        self.node_idx == other.node_idx && self.lower_bound.to_bits() == other.lower_bound.to_bits()
    }
}

impl Eq for FrontierNode {}

impl PartialOrd for FrontierNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FrontierNode {
    fn cmp(&self, other: &Self) -> Ordering {
        self.lower_bound
            .total_cmp(&other.lower_bound)
            .then_with(|| self.node_idx.cmp(&other.node_idx))
    }
}

fn compare_candidates(
    a: &RankedCandidate,
    b: &RankedCandidate,
    points: &[IndexedPoint],
) -> Ordering {
    a.metric_dist.total_cmp(&b.metric_dist).then_with(|| {
        let id_a = points.get(a.point_idx).map_or("", |p| p.id.as_str());
        let id_b = points.get(b.point_idx).map_or("", |p| p.id.as_str());
        id_a.cmp(id_b)
    })
}

fn validate_query(query: &[f64], expected_dim: usize) -> Result<f64, EntityResolutionError> {
    if query.len() != expected_dim {
        return Err(EntityResolutionError::DimensionMismatch {
            expected: expected_dim,
            actual: query.len(),
        });
    }
    let mut norm_sq = 0.0_f64;
    for &coord in query {
        if !coord.is_finite() {
            return Err(EntityResolutionError::InvalidParameter(
                "query vector contains non-finite coordinate".to_owned(),
            ));
        }
        norm_sq += coord * coord;
    }
    Ok(norm_sq.sqrt())
}

fn encode_point(id: &str, values: &[f64], quantization: QuantizationMode) -> IndexedPoint {
    match quantization {
        QuantizationMode::FullPrecision => {
            let norm = values.iter().map(|v| v * v).sum::<f64>().sqrt();
            IndexedPoint {
                id: id.to_owned(),
                coords: StoredCoords::Full(values.to_vec()),
                norm,
            }
        }
        QuantizationMode::ScalarI8 => {
            let abs_max = values.iter().copied().map(f64::abs).fold(0.0_f64, f64::max);
            let scale = if abs_max <= NORM_EPS {
                1.0
            } else {
                abs_max / QUANT_MAX
            };
            let mut quantized = Vec::with_capacity(values.len());
            let mut norm_sq = 0.0_f64;
            for &v in values {
                let q = round_clamped_i8(v / scale);
                let recon = f64::from(q) * scale;
                norm_sq += recon * recon;
                quantized.push(q);
            }
            IndexedPoint {
                id: id.to_owned(),
                coords: StoredCoords::QuantizedI8 {
                    scale,
                    values: quantized,
                },
                norm: norm_sq.sqrt(),
            }
        }
    }
}

fn round_clamped_i8(value: f64) -> i8 {
    if !value.is_finite() {
        return 0;
    }
    let rounded = value.round().clamp(-QUANT_MAX, QUANT_MAX);
    let mut lo = -127_i8;
    let mut hi = 127_i8;
    while lo < hi {
        let mid_i16 = i16::from(lo)
            .saturating_add(i16::from(hi))
            .saturating_add(if i16::from(lo).saturating_add(i16::from(hi)) < 0 {
                -1
            } else {
                0
            })
            .checked_div(2)
            .unwrap_or(0);
        let mid = i8::try_from(mid_i16).unwrap_or(0);
        if f64::from(mid) < rounded {
            lo = mid.saturating_add(1);
        } else {
            hi = mid;
        }
    }
    lo
}

fn metric_distance_query(
    point: &IndexedPoint,
    query: &[f64],
    query_norm: f64,
    metric: DistanceMetric,
) -> f64 {
    match metric {
        DistanceMetric::L2 => l2_point_query(point, query),
        DistanceMetric::Cosine => {
            let cos_sim = cosine_point_query(point, query, query_norm);
            chord_distance_from_cosine(cos_sim, point.norm, query_norm)
        }
    }
}

fn l2_point_query(point: &IndexedPoint, query: &[f64]) -> f64 {
    let mut sum_sq = 0.0_f64;
    match &point.coords {
        StoredCoords::Full(vals) => {
            for (&a, &b) in vals.iter().zip(query.iter()) {
                let diff = a - b;
                sum_sq += diff * diff;
            }
        }
        StoredCoords::QuantizedI8 { scale, values } => {
            for (&q, &b) in values.iter().zip(query.iter()) {
                let diff = f64::from(q) * *scale - b;
                sum_sq += diff * diff;
            }
        }
    }
    normalize_float(sum_sq.sqrt())
}

fn l2_between_points(a: &IndexedPoint, b: &IndexedPoint) -> f64 {
    let mut sum_sq = 0.0_f64;
    let len = point_len(a).min(point_len(b));
    for i in 0..len {
        let diff = point_coord(a, i) - point_coord(b, i);
        sum_sq += diff * diff;
    }
    normalize_float(sum_sq.sqrt())
}

fn cosine_point_query(point: &IndexedPoint, query: &[f64], query_norm: f64) -> f64 {
    if point.norm <= NORM_EPS || query_norm <= NORM_EPS {
        return 0.0;
    }
    let mut dot = 0.0_f64;
    match &point.coords {
        StoredCoords::Full(vals) => {
            for (&a, &b) in vals.iter().zip(query.iter()) {
                dot += a * b;
            }
        }
        StoredCoords::QuantizedI8 { scale, values } => {
            for (&q, &b) in values.iter().zip(query.iter()) {
                dot += (f64::from(q) * *scale) * b;
            }
        }
    }
    (dot / (point.norm * query_norm)).clamp(-1.0, 1.0)
}

fn cosine_between_points(a: &IndexedPoint, b: &IndexedPoint) -> f64 {
    if a.norm <= NORM_EPS || b.norm <= NORM_EPS {
        return 0.0;
    }
    let len = point_len(a).min(point_len(b));
    let mut dot = 0.0_f64;
    for i in 0..len {
        dot += point_coord(a, i) * point_coord(b, i);
    }
    (dot / (a.norm * b.norm)).clamp(-1.0, 1.0)
}

fn chord_distance_from_cosine(cos_sim: f64, norm_a: f64, norm_b: f64) -> f64 {
    if norm_a <= NORM_EPS && norm_b <= NORM_EPS {
        return 0.0;
    }
    if norm_a <= NORM_EPS || norm_b <= NORM_EPS {
        return std::f64::consts::SQRT_2;
    }
    let sq = (2.0 * (1.0 - cos_sim.clamp(-1.0, 1.0))).max(0.0);
    normalize_float(sq.sqrt())
}

fn point_len(point: &IndexedPoint) -> usize {
    match &point.coords {
        StoredCoords::Full(vals) => vals.len(),
        StoredCoords::QuantizedI8 { values, .. } => values.len(),
    }
}

fn point_coord(point: &IndexedPoint, idx: usize) -> f64 {
    match &point.coords {
        StoredCoords::Full(vals) => vals.get(idx).copied().unwrap_or(0.0),
        StoredCoords::QuantizedI8 { scale, values } => {
            f64::from(values.get(idx).copied().unwrap_or(0)) * *scale
        }
    }
}
