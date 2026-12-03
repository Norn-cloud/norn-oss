use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde_json::{Value, json};

use super::index::IndexedUnit;
use super::{IrSurface, StructuralCluster, StructuralGraph, StructuralIndex, UnitKey};

const BPS: u32 = 10_000;
pub(super) const PAIR_BUDGET: usize = 4_096;
const POSTING_BUDGET: usize = 65_536;
const RESULT_LIMIT: usize = 128;
const DIFF_LIMIT: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Feature {
    Node(String),
    Edge(String, String, String),
    Contract(String),
}

impl Feature {
    fn detail(&self) -> String {
        match self {
            Self::Node(label) => label.clone(),
            Self::Edge(source, role, target) => format!("{source} -[{role}]-> {target}"),
            Self::Contract(label) => label.clone(),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct FeatureBag {
    counts: BTreeMap<Feature, usize>,
    weight: usize,
}

impl FeatureBag {
    pub(super) fn from_graph(graph: &StructuralGraph) -> Self {
        let mut bag = Self::default();
        for node in &graph.nodes {
            bag.add(Feature::Node(node.label.clone()));
        }
        for edge in &graph.edges {
            if let (Some(source), Some(target)) =
                (graph.nodes.get(edge.from), graph.nodes.get(edge.to))
            {
                bag.add(Feature::Edge(
                    source.label.clone(),
                    edge.label.clone(),
                    target.label.clone(),
                ));
            }
        }
        bag
    }

    pub(super) fn contract(labels: impl IntoIterator<Item = String>) -> Self {
        let mut bag = Self::default();
        for label in labels {
            bag.add(Feature::Contract(label));
        }
        bag
    }

    fn add(&mut self, feature: Feature) {
        let count = self.counts.entry(feature).or_default();
        *count = count.saturating_add(1);
        self.weight = self.weight.saturating_add(1);
    }

    fn shared_weight(&self, other: &Self) -> usize {
        let (small, large) = if self.counts.len() <= other.counts.len() {
            (self, other)
        } else {
            (other, self)
        };
        small
            .counts
            .iter()
            .map(|(key, count)| (*count).min(large.count(key)))
            .sum()
    }

    fn count(&self, key: &Feature) -> usize {
        self.counts.get(key).copied().unwrap_or_default()
    }

    fn diff(&self, other: &Self) -> FeatureDiff {
        let mut diff = FeatureDiff::default();
        for (feature, &reference_count) in &self.counts {
            let comparison_count = other.count(feature);
            FeatureDiff::record(
                &mut diff.shared_features,
                &mut diff.shared_omitted,
                feature,
                reference_count.min(comparison_count),
            );
            FeatureDiff::record(
                &mut diff.missing_features,
                &mut diff.missing_omitted,
                feature,
                reference_count.saturating_sub(comparison_count),
            );
        }
        for (feature, &comparison_count) in &other.counts {
            FeatureDiff::record(
                &mut diff.extra_features,
                &mut diff.extra_omitted,
                feature,
                comparison_count.saturating_sub(self.count(feature)),
            );
        }
        diff
    }
}

/// One feature and its multiplicity in a structural diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureCount {
    /// Node label or directed edge with both endpoint labels.
    pub feature: String,
    /// Number of occurrences.
    pub count: usize,
}

/// Counted differences, relative to the left peer or installed base.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeatureDiff {
    /// Occurrences shared by both units.
    pub shared_features: Vec<FeatureCount>,
    /// Occurrences found only in the right peer or candidate.
    pub extra_features: Vec<FeatureCount>,
    /// Occurrences found only in the left peer or base.
    pub missing_features: Vec<FeatureCount>,
    /// Distinct shared entries omitted from the preview.
    pub shared_omitted: usize,
    /// Distinct extra entries omitted from the preview.
    pub extra_omitted: usize,
    /// Distinct missing entries omitted from the preview.
    pub missing_omitted: usize,
}

impl FeatureDiff {
    fn record(
        entries: &mut Vec<FeatureCount>,
        omitted: &mut usize,
        feature: &Feature,
        count: usize,
    ) {
        if count == 0 {
            return;
        }
        if entries.len() == DIFF_LIMIT {
            *omitted = omitted.saturating_add(1);
        } else {
            let detail = feature.detail();
            let mut chars = detail.chars();
            let mut feature: String = chars.by_ref().take(512).collect();
            if chars.next().is_some() {
                feature.push('…');
            }
            entries.push(FeatureCount { feature, count });
        }
    }
}

/// Work and result counts for structural comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchStats {
    /// Number of pairs submitted to the scorer or exact checker.
    pub compared: usize,
    /// Number of pairs left unscored (including index filtering), or undecided exact checks.
    pub omitted: usize,
    /// Number of scored matches dropped by the result cap.
    pub truncated: usize,
    /// A comparison, posting, or exact proof budget prevented further work.
    pub budget_exhausted: bool,
}

/// An advisory Jaccard match between two candidate units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NearDuplicateMatch {
    /// Shared IR surface.
    pub surface: IrSurface,
    /// Reference unit identifier.
    pub left_id: String,
    /// Comparison unit identifier.
    pub right_id: String,
    /// Weighted Jaccard in basis points, with 10,000 reserved for verified identity.
    pub similarity_bps: u32,
    /// Total shared feature weight.
    pub shared_features: usize,
    /// Total feature weight in the union.
    pub union_features: usize,
    /// Bounded previews of the shared and differing features.
    pub diff: FeatureDiff,
}

/// An advisory containment match against an explicitly supplied base layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseMatch {
    /// Shared IR surface.
    pub surface: IrSurface,
    /// Candidate unit identifier.
    pub candidate_id: String,
    /// Base unit identifier.
    pub base_id: String,
    /// Weighted Jaccard in basis points, with 10,000 reserved for verified identity.
    pub similarity_bps: u32,
    /// Directional coverage in basis points.
    pub base_coverage_bps: u32,
    /// Total weight in the base feature bag.
    pub base_weight: usize,
    /// Total shared feature weight.
    pub shared_weight: usize,
    /// Which features were compared: the full graph or the declared interface contract.
    pub feature_basis: &'static str,
    /// Bounded previews relative to the base.
    pub diff: FeatureDiff,
    /// A checked reuse suggestion or a neutral explanation of the overlap.
    pub suggestion: String,
}

impl BaseMatch {
    /// Fraction of the reference feature weight carried by the candidate.
    #[must_use]
    pub fn base_coverage(&self) -> f64 {
        let shared = u32::try_from(self.shared_weight).unwrap_or(u32::MAX);
        let base = u32::try_from(self.base_weight).unwrap_or(u32::MAX).max(1);
        f64::from(shared) / f64::from(base)
    }
}

impl MatchStats {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "compared": self.compared,
            "omitted": self.omitted,
            "truncated": self.truncated,
            "budgetExhausted": self.budget_exhausted,
        })
    }
}

impl FeatureDiff {
    fn append_to(&self, value: &mut Value) {
        let preview = |features: &[FeatureCount]| {
            Value::Array(
                features
                    .iter()
                    .map(|row| json!({"feature": row.feature, "count": row.count}))
                    .collect(),
            )
        };
        if let Some(fields) = value.as_object_mut() {
            fields.extend([
                ("sharedFeatures".to_owned(), preview(&self.shared_features)),
                ("extraFeatures".to_owned(), preview(&self.extra_features)),
                (
                    "missingFeatures".to_owned(),
                    preview(&self.missing_features),
                ),
                ("sharedOmitted".to_owned(), json!(self.shared_omitted)),
                ("extraOmitted".to_owned(), json!(self.extra_omitted)),
                ("missingOmitted".to_owned(), json!(self.missing_omitted)),
            ]);
        }
    }
}

impl NearDuplicateMatch {
    pub(super) fn to_json(&self) -> Value {
        let mut value = json!({
            "surface": self.surface.as_str(),
            "leftId": self.left_id,
            "rightId": self.right_id,
            "similarityBps": self.similarity_bps,
            "sharedWeight": self.shared_features,
            "unionFeatures": self.union_features,
        });
        self.diff.append_to(&mut value);
        value
    }
}

impl BaseMatch {
    pub(super) fn to_json(&self) -> Value {
        let mut value = json!({
            "surface": self.surface.as_str(),
            "candidateId": self.candidate_id,
            "baseId": self.base_id,
            "similarityBps": self.similarity_bps,
            "baseCoverage": self.base_coverage(),
            "baseCoverageBps": self.base_coverage_bps,
            "baseWeight": self.base_weight,
            "sharedWeight": self.shared_weight,
            "featureBasis": self.feature_basis,
            "suggestion": self.suggestion,
        });
        self.diff.append_to(&mut value);
        value
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Peer,
    Base,
    InterfaceContract,
}

impl Mode {
    fn bag(self, unit: &IndexedUnit) -> Option<&FeatureBag> {
        match self {
            Self::Peer | Self::Base => Some(&unit.features),
            Self::InterfaceContract => unit.contract.as_ref().map(|contract| &contract.features),
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct RankedPair<'a> {
    priority: Reverse<u32>,
    similarity: Reverse<u32>,
    reference: &'a UnitKey,
    comparison: &'a UnitKey,
    union: usize,
    shared: usize,
}

struct Query<'a, 'p> {
    rank: usize,
    reference: &'a UnitKey,
    features: &'a FeatureBag,
    postings: Vec<&'p [usize]>,
    cursor: usize,
    seen: BTreeSet<usize>,
}

impl Query<'_, '_> {
    fn next_posting(&mut self) -> Option<usize> {
        while let Some(posting) = self.postings.get(self.cursor) {
            if let Some((&next, remaining)) = posting.split_first() {
                *self.postings.get_mut(self.cursor)? = remaining;
                return Some(next);
            }
            self.cursor = self.cursor.saturating_add(1);
        }
        None
    }
}

#[derive(Default)]
struct Search<'a> {
    ranked: BTreeSet<RankedPair<'a>>,
    stats: MatchStats,
    posting_visits: usize,
}

impl<'a> Search<'a> {
    fn run(
        &mut self,
        references: &'a StructuralIndex,
        comparisons: &'a StructuralIndex,
        mode: Mode,
        minimum: u32,
        same_cluster: impl Fn(&UnitKey, &UnitKey) -> bool,
    ) {
        if references.units.is_empty() || comparisons.units.is_empty() {
            return;
        }
        let units: Vec<_> = comparisons.units.iter().collect();
        let mut postings: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (rank, (key, unit)) in units.iter().enumerate() {
            if mode == Mode::InterfaceContract && !super::entity::is_object(unit) {
                continue;
            }
            if let Some(bag) = mode.bag(unit) {
                for feature in bag.counts.keys() {
                    postings
                        .entry((key.surface, feature))
                        .or_default()
                        .push(rank);
                }
            }
        }
        let mut queries = Vec::new();
        for (rank, (key, unit)) in references.units.iter().enumerate() {
            if mode == Mode::InterfaceContract && !super::entity::is_interface(unit) {
                continue;
            }
            let Some(features) = mode.bag(unit) else {
                continue;
            };
            let mut ordered: Vec<_> = features
                .counts
                .iter()
                .filter_map(|(feature, &count)| {
                    let posting = postings
                        .get(&(key.surface, feature))
                        .map_or(&[][..], Vec::as_slice);
                    let start = if mode == Mode::Peer {
                        posting.partition_point(|&other| other <= rank)
                    } else {
                        0
                    };
                    Some((posting.get(start..)?, count))
                })
                .collect();
            ordered.sort_by_key(|(posting, _)| posting.len());
            // A qualifying pair must share a prefix feature once the suffix alone falls below the cutoff.
            let mut remaining = features.weight;
            let mut prefix = Vec::new();
            for (posting, count) in ordered {
                if remaining == 0 || ratio_bps(remaining, features.weight) < minimum {
                    break;
                }
                remaining = remaining.saturating_sub(count);
                if !posting.is_empty() {
                    prefix.push(posting);
                }
            }
            if !prefix.is_empty() {
                queries.push(Query {
                    rank,
                    reference: key,
                    features,
                    postings: prefix,
                    cursor: 0,
                    seen: BTreeSet::new(),
                });
            }
        }
        queries.sort_by_key(|query| {
            (
                query.postings.first().map_or(0, |list| list.len()),
                query.rank,
            )
        });
        // Interleave queries so a dense posting for one unit cannot take the entire budget.
        let mut pending = VecDeque::from(queries);
        while let Some(mut query) = pending.pop_front() {
            let Some(other_rank) = query.next_posting() else {
                continue;
            };
            if self.stats.compared == PAIR_BUDGET || self.posting_visits == POSTING_BUDGET {
                self.stats.budget_exhausted = true;
                break;
            }
            self.posting_visits = self.posting_visits.saturating_add(1);
            if query.seen.insert(other_rank)
                && let Some(&(other, unit)) = units.get(other_rank)
                && !(mode == Mode::Base
                    && super::entity::is_object(unit)
                    && references
                        .units
                        .get(query.reference)
                        .is_some_and(super::entity::is_interface))
                && !same_cluster(query.reference, other)
                && let Some(comparison) = mode.bag(unit)
            {
                self.score(&query, other, comparison, mode, minimum);
            }
            pending.push_back(query);
        }
    }

    fn score(
        &mut self,
        query: &Query<'a, '_>,
        other: &'a UnitKey,
        comparison: &FeatureBag,
        mode: Mode,
        minimum: u32,
    ) {
        let left = query.features.weight;
        let right = comparison.weight;
        let upper_bound = if mode == Mode::Peer {
            left.max(right)
        } else {
            left
        };
        if ratio_bps(left.min(right), upper_bound) < minimum {
            return;
        }
        self.stats.compared = self.stats.compared.saturating_add(1);
        let shared = query.features.shared_weight(comparison);
        let union = left.saturating_add(right).saturating_sub(shared);
        // Full structural identity requires the exact check, even for equal bags.
        let similarity = ratio_bps(shared, union).min(BPS.saturating_sub(1));
        let priority = if mode == Mode::Peer {
            similarity
        } else {
            ratio_bps(shared, left)
        };
        if shared == 0 || priority < minimum {
            return;
        }
        self.ranked.insert(RankedPair {
            priority: Reverse(priority),
            similarity: Reverse(similarity),
            reference: query.reference,
            comparison: other,
            union,
            shared,
        });
        if self.ranked.len() > RESULT_LIMIT {
            self.ranked.pop_last();
            self.stats.truncated = self.stats.truncated.saturating_add(1);
        }
    }
}

fn ratio_bps(numerator: usize, denominator: usize) -> u32 {
    let numerator = u128::try_from(numerator).unwrap_or_default();
    let denominator = u128::try_from(denominator).unwrap_or_default();
    let score = numerator
        .saturating_mul(u128::from(BPS))
        .checked_div(denominator)
        .unwrap_or_default();
    u32::try_from(score).unwrap_or(BPS)
}

fn count_pairs(reference: &StructuralIndex, comparison: &StructuralIndex, mode: Mode) -> usize {
    let mut counts: BTreeMap<_, usize> = BTreeMap::new();
    for key in comparison.units.keys() {
        let count = counts.entry(key.surface).or_default();
        *count = count.saturating_add(1);
    }
    reference
        .units
        .keys()
        .map(|key| {
            let count = counts.get(&key.surface).copied().unwrap_or_default();
            if mode == Mode::Peer {
                count.saturating_sub(1)
            } else {
                count
            }
        })
        .sum::<usize>()
        .checked_div(if mode == Mode::Peer { 2 } else { 1 })
        .unwrap_or_default()
}

pub(super) fn peer_matches(
    index: &StructuralIndex,
    exact: &[StructuralCluster],
    minimum: u32,
) -> (Vec<NearDuplicateMatch>, MatchStats) {
    let clusters: BTreeMap<_, _> = exact
        .iter()
        .enumerate()
        .flat_map(|(cluster, group)| {
            group
                .members
                .iter()
                .map(move |member| ((group.surface, member.as_str()), cluster))
        })
        .collect();
    let mut search = Search::default();
    search.run(index, index, Mode::Peer, minimum, |left, right| {
        clusters
            .get(&(left.surface, left.id.as_str()))
            .is_some_and(|cluster| {
                clusters.get(&(right.surface, right.id.as_str())) == Some(cluster)
            })
    });
    let matches = search
        .ranked
        .into_iter()
        .filter_map(|pair| {
            let left = &index.units.get(pair.reference)?.features;
            let right = &index.units.get(pair.comparison)?.features;
            Some(NearDuplicateMatch {
                surface: pair.reference.surface,
                left_id: pair.reference.id.clone(),
                right_id: pair.comparison.id.clone(),
                similarity_bps: pair.similarity.0,
                shared_features: pair.shared,
                union_features: pair.union,
                diff: left.diff(right),
            })
        })
        .collect();
    search.stats.omitted =
        count_pairs(index, index, Mode::Peer).saturating_sub(search.stats.compared);
    (matches, search.stats)
}

pub(super) fn base_matches(
    candidate: &StructuralIndex,
    base: &StructuralIndex,
    minimum: u32,
) -> (Vec<BaseMatch>, MatchStats) {
    let mut search = Search::default();
    search.run(base, candidate, Mode::InterfaceContract, minimum, |_, _| {
        false
    });
    search.run(base, candidate, Mode::Base, minimum, |_, _| false);
    let matches = search
        .ranked
        .into_iter()
        .filter_map(|pair| {
            let reference = base.units.get(pair.reference)?;
            let comparison = candidate.units.get(pair.comparison)?;
            let mode =
                if super::entity::is_interface(reference) && super::entity::is_object(comparison) {
                    Mode::InterfaceContract
                } else {
                    Mode::Base
                };
            let left = mode.bag(reference)?;
            let right = mode.bag(comparison)?;
            Some(BaseMatch {
                surface: pair.reference.surface,
                candidate_id: pair.comparison.id.clone(),
                base_id: pair.reference.id.clone(),
                similarity_bps: if pair.similarity.0 == BPS.saturating_sub(1)
                    && mode == Mode::Base
                    && base.verified_match(pair.reference, candidate, pair.comparison)
                {
                    BPS
                } else {
                    pair.similarity.0
                },
                base_coverage_bps: pair.priority.0,
                base_weight: left.weight,
                shared_weight: pair.shared,
                feature_basis: if mode == Mode::InterfaceContract {
                    "declaredInterfaceContract"
                } else {
                    "structuralGraph"
                },
                diff: left.diff(right),
                suggestion: super::entity::suggestion(reference, comparison, &pair.reference.id),
            })
        })
        .collect();
    search.stats.omitted =
        count_pairs(base, candidate, Mode::Base).saturating_sub(search.stats.compared);
    (matches, search.stats)
}
