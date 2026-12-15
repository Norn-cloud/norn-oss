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
            Self::Node(label) | Self::Contract(label) => label.clone(),
            Self::Edge(s, r, t) => format!("{s} -[{r}]-> {t}"),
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
            if let (Some(s), Some(d)) = (graph.nodes.get(edge.from), graph.nodes.get(edge.to)) {
                bag.add(Feature::Edge(
                    s.label.clone(),
                    edge.label.clone(),
                    d.label.clone(),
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
            .map(|(k, &c)| c.min(large.count(k)))
            .sum()
    }

    fn count(&self, key: &Feature) -> usize {
        self.counts.get(key).copied().unwrap_or_default()
    }

    fn diff(&self, other: &Self) -> FeatureDiff {
        let mut diff = FeatureDiff::default();
        for (f, &rc) in &self.counts {
            let cc = other.count(f);
            FeatureDiff::record(
                &mut diff.shared_features,
                &mut diff.shared_omitted,
                f,
                rc.min(cc),
            );
            FeatureDiff::record(
                &mut diff.missing_features,
                &mut diff.missing_omitted,
                f,
                rc.saturating_sub(cc),
            );
        }
        for (f, &cc) in &other.counts {
            FeatureDiff::record(
                &mut diff.extra_features,
                &mut diff.extra_omitted,
                f,
                cc.saturating_sub(self.count(f)),
            );
        }
        diff
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureCount {
    pub feature: String,
    pub count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeatureDiff {
    pub shared_features: Vec<FeatureCount>,
    pub extra_features: Vec<FeatureCount>,
    pub missing_features: Vec<FeatureCount>,
    pub shared_omitted: usize,
    pub extra_omitted: usize,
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
            let mut text: String = chars.by_ref().take(512).collect();
            if chars.next().is_some() {
                text.push('…');
            }
            entries.push(FeatureCount {
                feature: text,
                count,
            });
        }
    }

    fn append_to(&self, value: &mut Value) {
        let preview = |fs: &[FeatureCount]| {
            Value::Array(
                fs.iter()
                    .map(|r| json!({"feature": r.feature, "count": r.count}))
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchStats {
    pub compared: usize,
    pub omitted: usize,
    pub truncated: usize,
    pub budget_exhausted: bool,
}

impl MatchStats {
    pub(super) fn to_json(&self) -> Value {
        json!({"compared": self.compared, "omitted": self.omitted, "truncated": self.truncated, "budgetExhausted": self.budget_exhausted})
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NearDuplicateMatch {
    pub surface: IrSurface,
    pub left_id: String,
    pub right_id: String,
    pub similarity_bps: u32,
    pub shared_features: usize,
    pub union_features: usize,
    pub diff: FeatureDiff,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseMatch {
    pub surface: IrSurface,
    pub candidate_id: String,
    pub base_id: String,
    pub similarity_bps: u32,
    pub base_coverage_bps: u32,
    pub base_weight: usize,
    pub shared_weight: usize,
    pub feature_basis: &'static str,
    pub diff: FeatureDiff,
    pub suggestion: String,
}

impl BaseMatch {
    #[must_use]
    pub fn base_coverage(&self) -> f64 {
        let shared = u32::try_from(self.shared_weight).unwrap_or(u32::MAX);
        let base = u32::try_from(self.base_weight).unwrap_or(u32::MAX).max(1);
        f64::from(shared) / f64::from(base)
    }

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
            Self::InterfaceContract => unit.contract.as_ref().map(|c| &c.features),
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

fn build_query<'a, 'p>(
    rank: usize,
    key: &'a UnitKey,
    features: &'a FeatureBag,
    postings: &'p BTreeMap<(IrSurface, &'a Feature), Vec<usize>>,
    mode: Mode,
    minimum: u32,
) -> Option<Query<'a, 'p>> {
    let mut ordered: Vec<_> = features
        .counts
        .iter()
        .filter_map(|(feature, &count)| {
            let p = postings
                .get(&(key.surface, feature))
                .map_or(&[][..], Vec::as_slice);
            let start = if mode == Mode::Peer {
                p.partition_point(|&other| other <= rank)
            } else {
                0
            };
            Some((p.get(start..)?, count))
        })
        .collect();
    ordered.sort_by_key(|(p, _)| p.len());
    let (mut remaining, mut prefix) = (features.weight, Vec::new());
    for (p, count) in ordered {
        if remaining == 0 || ratio_bps(remaining, features.weight) < minimum {
            break;
        }
        remaining = remaining.saturating_sub(count);
        if !p.is_empty() {
            prefix.push(p);
        }
    }
    (!prefix.is_empty()).then(|| Query {
        rank,
        reference: key,
        features,
        postings: prefix,
        cursor: 0,
        seen: BTreeSet::new(),
    })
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
            for f in mode.bag(unit).into_iter().flat_map(|b| b.counts.keys()) {
                postings.entry((key.surface, f)).or_default().push(rank);
            }
        }
        let mut queries: Vec<_> = references
            .units
            .iter()
            .enumerate()
            .filter_map(|(rank, (key, unit))| {
                if mode == Mode::InterfaceContract && !super::entity::is_interface(unit) {
                    return None;
                }
                build_query(rank, key, mode.bag(unit)?, &postings, mode, minimum)
            })
            .collect();
        queries.sort_by_key(|q| (q.postings.first().map_or(0, |l| l.len()), q.rank));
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
                && let Some(comp) = mode.bag(unit)
            {
                self.score(&query, other, comp, mode, minimum);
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
        let (left, right) = (query.features.weight, comparison.weight);
        let upper = if mode == Mode::Peer {
            left.max(right)
        } else {
            left
        };
        if ratio_bps(left.min(right), upper) < minimum {
            return;
        }
        self.stats.compared = self.stats.compared.saturating_add(1);
        let shared = query.features.shared_weight(comparison);
        let union = left.saturating_add(right).saturating_sub(shared);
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
    let score = u128::try_from(numerator)
        .unwrap_or_default()
        .saturating_mul(u128::from(BPS))
        .checked_div(u128::try_from(denominator).unwrap_or_default())
        .unwrap_or_default();
    u32::try_from(score).unwrap_or(BPS)
}

fn count_pairs(reference: &StructuralIndex, comparison: &StructuralIndex, mode: Mode) -> usize {
    let mut counts: BTreeMap<_, usize> = BTreeMap::new();
    for key in comparison.units.keys() {
        let c = counts.entry(key.surface).or_default();
        *c = c.saturating_add(1);
    }
    reference
        .units
        .keys()
        .map(|k| {
            let c = counts.get(&k.surface).copied().unwrap_or_default();
            if mode == Mode::Peer {
                c.saturating_sub(1)
            } else {
                c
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
        .flat_map(|(c, g)| g.members.iter().map(move |m| ((g.surface, m.as_str()), c)))
        .collect();
    let mut search = Search::default();
    search.run(index, index, Mode::Peer, minimum, |l, r| {
        clusters
            .get(&(l.surface, l.id.as_str()))
            .is_some_and(|c| clusters.get(&(r.surface, r.id.as_str())) == Some(c))
    });
    let matches = search
        .ranked
        .into_iter()
        .filter_map(|p| {
            let (l, r) = (
                &index.units.get(p.reference)?.features,
                &index.units.get(p.comparison)?.features,
            );
            Some(NearDuplicateMatch {
                surface: p.reference.surface,
                left_id: p.reference.id.clone(),
                right_id: p.comparison.id.clone(),
                similarity_bps: p.similarity.0,
                shared_features: p.shared,
                union_features: p.union,
                diff: l.diff(r),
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
        .filter_map(|p| {
            let (reference, comparison) = (
                base.units.get(p.reference)?,
                candidate.units.get(p.comparison)?,
            );
            let mode =
                if super::entity::is_interface(reference) && super::entity::is_object(comparison) {
                    Mode::InterfaceContract
                } else {
                    Mode::Base
                };
            let (left, right) = (mode.bag(reference)?, mode.bag(comparison)?);
            Some(BaseMatch {
                surface: p.reference.surface,
                candidate_id: p.comparison.id.clone(),
                base_id: p.reference.id.clone(),
                similarity_bps: if p.similarity.0 == BPS.saturating_sub(1)
                    && mode == Mode::Base
                    && base.verified_match(p.reference, candidate, p.comparison)
                {
                    BPS
                } else {
                    p.similarity.0
                },
                base_coverage_bps: p.priority.0,
                base_weight: left.weight,
                shared_weight: p.shared,
                feature_basis: if mode == Mode::InterfaceContract {
                    "declaredInterfaceContract"
                } else {
                    "structuralGraph"
                },
                diff: left.diff(right),
                suggestion: super::entity::suggestion(reference, comparison, &p.reference.id),
            })
        })
        .collect();
    search.stats.omitted =
        count_pairs(base, candidate, Mode::Base).saturating_sub(search.stats.compared);
    (matches, search.stats)
}
