//! Deterministic pure-Rust metric and cosine VP-Tree vector index backed by
//! `vpsearch` with `i8` scalar quantization for compact storage (`#27`, `#207`).
//!
//! Uses unit-sphere chord distance `sqrt(2 * (1 - cos_sim))` internally for
//! [`DistanceMetric::Cosine`] so VP-Tree triangle-inequality pruning is
//! mathematically exact while returning standard cosine distance `1 - cos_sim`.
//! All index construction and tie-breaking are strictly deterministic by `id`
//! with zero random number generation.
//!
//! Ring 0 — pure, deterministic, zero IO, `wasm32-unknown-unknown` compatible.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::JsonValue;
use vpsearch::{BestCandidate, MetricSpace, Owned, Tree};

use super::{EntityResolutionError, canonical_value, normalize_float};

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

#[derive(Debug, Clone, Copy)]
struct PointMetric;

impl MetricSpace<PointMetric> for IndexedPoint {
    type UserData = DistanceMetric;
    type Distance = f64;

    fn distance(&self, other: &Self, metric: &Self::UserData) -> Self::Distance {
        match metric {
            DistanceMetric::L2 => l2_between_points(self, other),
            DistanceMetric::Cosine => {
                let cos_sim = cosine_between_points(self, other);
                chord_distance_from_cosine(cos_sim, self.norm, other.norm)
            }
        }
    }
}

#[derive(Debug, Clone)]
struct RankedCandidate {
    metric_dist: f64,
    id: String,
}

struct TopKCollector {
    k: usize,
    evals: usize,
    max_evals: Option<usize>,
    best: Vec<RankedCandidate>,
}

impl TopKCollector {
    fn new(k: usize, max_evals: Option<usize>) -> Self {
        Self {
            k,
            evals: 0,
            max_evals,
            best: Vec::with_capacity(k.saturating_add(1)),
        }
    }

    fn compare(a: &RankedCandidate, b: &RankedCandidate) -> Ordering {
        a.metric_dist
            .total_cmp(&b.metric_dist)
            .then_with(|| a.id.cmp(&b.id))
    }
}

impl BestCandidate<IndexedPoint, PointMetric> for TopKCollector {
    type Output = Vec<RankedCandidate>;

    fn consider(
        &mut self,
        item: &IndexedPoint,
        distance: f64,
        _candidate_index: usize,
        _user_data: &DistanceMetric,
    ) {
        if self.max_evals.is_some_and(|limit| self.evals >= limit) {
            return;
        }
        self.evals = self.evals.saturating_add(1);
        let candidate = RankedCandidate {
            metric_dist: distance,
            id: item.id.clone(),
        };
        let should_insert = self.best.len() < self.k
            || self
                .best
                .last()
                .is_none_or(|worst| Self::compare(&candidate, worst).is_lt());
        if should_insert {
            self.best.push(candidate);
            self.best.sort_by(Self::compare);
            if self.best.len() > self.k {
                self.best.truncate(self.k);
            }
        }
    }

    fn distance(&self) -> f64 {
        if self.max_evals.is_some_and(|limit| self.evals >= limit) {
            return 0.0;
        }
        if self.best.len() < self.k {
            f64::INFINITY
        } else {
            self.best
                .last()
                .map_or(f64::INFINITY, |worst| worst.metric_dist + NORM_EPS)
        }
    }

    fn result(self, _user_data: &DistanceMetric) -> Self::Output {
        self.best
    }
}

/// Deterministic `vpsearch` VP-Tree vector index supporting exact top-`k` and
/// budgeted approximate nearest-neighbor (`ANN`) search with optional `i8`
/// scalar quantization.
#[derive(Debug)]
pub struct VectorIndex {
    metric: DistanceMetric,
    quantization: QuantizationMode,
    dimension: usize,
    points: Vec<IndexedPoint>,
    tree: Tree<IndexedPoint, PointMetric, Owned<DistanceMetric>>,
}

impl Clone for VectorIndex {
    fn clone(&self) -> Self {
        Self {
            metric: self.metric,
            quantization: self.quantization,
            dimension: self.dimension,
            points: self.points.clone(),
            tree: Tree::new_with_user_data_owned(&self.points, self.metric),
        }
    }
}

impl PartialEq for VectorIndex {
    fn eq(&self, other: &Self) -> bool {
        self.metric == other.metric
            && self.quantization == other.quantization
            && self.dimension == other.dimension
            && self.points == other.points
    }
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
        let tree = Tree::new_with_user_data_owned(&points, metric);

        Ok(Self {
            metric,
            quantization,
            dimension,
            points,
            tree,
        })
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

    /// Exact deterministic top-`k` nearest-neighbor search using `vpsearch`
    /// triangle-inequality pruning and deterministic tie-breaking by `id`.
    pub fn search_exact(
        &self,
        query: &[f64],
        k: usize,
    ) -> Result<Vec<VectorSearchHit>, EntityResolutionError> {
        let query_norm = validate_query(query, self.dimension)?;
        if k == 0 || self.points.is_empty() {
            return Ok(Vec::new());
        }
        let needle = IndexedPoint {
            id: String::new(),
            coords: StoredCoords::Full(query.to_vec()),
            norm: query_norm,
        };
        let best =
            self.tree
                .find_nearest_custom(&needle, &self.metric, TopKCollector::new(k, None));
        Ok(self.finalize_hits(best))
    }

    /// Budgeted deterministic ANN search over the `vpsearch` VP-Tree, stopping
    /// once `max_distance_evals` distance evaluations are consumed.
    pub fn search_ann(
        &self,
        query: &[f64],
        k: usize,
        max_distance_evals: usize,
    ) -> Result<Vec<VectorSearchHit>, EntityResolutionError> {
        let query_norm = validate_query(query, self.dimension)?;
        if k == 0 || max_distance_evals == 0 || self.points.is_empty() {
            return Ok(Vec::new());
        }
        let needle = IndexedPoint {
            id: String::new(),
            coords: StoredCoords::Full(query.to_vec()),
            norm: query_norm,
        };
        let best = self.tree.find_nearest_custom(
            &needle,
            &self.metric,
            TopKCollector::new(k, Some(max_distance_evals)),
        );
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

    fn finalize_hits(&self, best: Vec<RankedCandidate>) -> Vec<VectorSearchHit> {
        let mut hits = Vec::with_capacity(best.len());
        for cand in best {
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
                id: cand.id,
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
        let sum = i16::from(lo).saturating_add(i16::from(hi));
        let mid_i16 = sum
            .saturating_add(if sum < 0 { -1 } else { 0 })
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

fn l2_between_points(a: &IndexedPoint, b: &IndexedPoint) -> f64 {
    let mut sum_sq = 0.0_f64;
    let len = point_len(a).min(point_len(b));
    for i in 0..len {
        let diff = point_coord(a, i) - point_coord(b, i);
        sum_sq += diff * diff;
    }
    normalize_float(sum_sq.sqrt())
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
