use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use arrow_array::{Array, StringArray};
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_datalog::kernel::csr::CsrGraph;
use norn_datalog::kernel::leapfrog::{find_directed_triangles, find_triangles_wcoj};
use norn_ir::v2::label::LabelSet;
use norn_linkage::{
    AdmittedProfile, Comparison, KeyNormalizer, Record, blocking_key, normalize_e164_phone,
    normalize_email, normalize_email_mailbox, normalize_iban, normalize_tax_id, score_pair,
};

use crate::snapshot_bus::{
    ColumnValues, SnapshotTable, label_flows_to_in_catalog, label_join, label_json,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphOlapError {
    MissingColumn(String),
    NonTextColumn(String),
    RowLengthMismatch,
    LabelEncode(String),
    NodeOverflow,
    BudgetExceeded,
}

impl fmt::Display for GraphOlapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "graph olap refused: {self:?}")
    }
}

impl std::error::Error for GraphOlapError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachabilityResult {
    pub nodes: Vec<String>,
    pub label: LabelSet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriangleResult {
    pub triangles: Vec<[String; 3]>,
    pub label: LabelSet,
}

#[derive(Debug, Clone)]
pub struct VisibleGraph {
    nodes: Vec<String>,
    node_ids: BTreeMap<String, u32>,
    csr: CsrGraph,
    label: LabelSet,
}

impl VisibleGraph {
    pub fn from_arrow_columns(
        src_col: &StringArray,
        dst_col: &StringArray,
        col_label: &LabelSet,
        row_labels: &[LabelSet],
        clearance: &LabelSet,
        catalog: Option<&LabelCatalog>,
    ) -> Result<Self, GraphOlapError> {
        let row_count = src_col.len();
        if dst_col.len() != row_count || (!row_labels.is_empty() && row_labels.len() != row_count) {
            return Err(GraphOlapError::RowLengthMismatch);
        }
        let mut nodes = Vec::new();
        let mut node_ids = BTreeMap::new();
        let mut edges = Vec::new();
        let mut joined = LabelSet::default();
        for idx in 0..row_count {
            if src_col.is_null(idx) || dst_col.is_null(idx) {
                continue;
            }
            let row_label = row_labels
                .get(idx)
                .map_or_else(|| col_label.clone(), |rl| label_join(rl, col_label));
            if !label_flows_to_in_catalog(catalog, &row_label, clearance) {
                continue;
            }
            joined = label_join(&joined, &row_label);
            let u = intern_node(&mut nodes, &mut node_ids, src_col.value(idx))?;
            let v = intern_node(&mut nodes, &mut node_ids, dst_col.value(idx))?;
            edges.push((u, v));
        }
        let csr = CsrGraph::from_edges(nodes.len(), &edges).ok_or(GraphOlapError::NodeOverflow)?;
        Ok(Self {
            nodes,
            node_ids,
            csr,
            label: joined,
        })
    }

    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    #[must_use]
    pub fn edge_count(&self) -> usize {
        self.csr.edge_count()
    }

    #[must_use]
    pub const fn label(&self) -> &LabelSet {
        &self.label
    }

    pub fn reachable_from(
        &self,
        seeds: &[&str],
        max_visited: usize,
    ) -> Result<ReachabilityResult, GraphOlapError> {
        let mut seed_ids = Vec::new();
        for &seed in seeds {
            if let Some(&id) = self.node_ids.get(seed) {
                seed_ids.push(id);
            }
        }
        let reached_ids = self
            .csr
            .reachable_from(&seed_ids, max_visited)
            .ok_or(GraphOlapError::BudgetExceeded)?;
        let mut out = Vec::with_capacity(reached_ids.len());
        for id in reached_ids {
            out.push(self.node_name(id)?);
        }
        out.sort();
        out.dedup();
        Ok(ReachabilityResult {
            nodes: out,
            label: self.label.clone(),
        })
    }

    pub fn directed_fraud_cycles(
        &self,
        max_triangles: usize,
    ) -> Result<TriangleResult, GraphOlapError> {
        let raw =
            find_directed_triangles(&self.csr, max_triangles).ok_or(GraphOlapError::BudgetExceeded)?;
        self.decode_triangles(&raw)
    }

    pub fn undirected_triangles(
        &self,
        max_triangles: usize,
    ) -> Result<TriangleResult, GraphOlapError> {
        let raw =
            find_triangles_wcoj(&self.csr, max_triangles).ok_or(GraphOlapError::BudgetExceeded)?;
        self.decode_triangles(&raw)
    }

    fn decode_triangles(&self, raw: &[[u32; 3]]) -> Result<TriangleResult, GraphOlapError> {
        let mut triangles = Vec::with_capacity(raw.len());
        for &[a, b, c] in raw {
            let mut names = [self.node_name(a)?, self.node_name(b)?, self.node_name(c)?];
            names.sort();
            triangles.push(names);
        }
        triangles.sort();
        triangles.dedup();
        Ok(TriangleResult {
            triangles,
            label: self.label.clone(),
        })
    }

    fn node_name(&self, id: u32) -> Result<String, GraphOlapError> {
        let idx = usize::try_from(id).map_err(|_ovf| GraphOlapError::NodeOverflow)?;
        self.nodes
            .get(idx)
            .cloned()
            .ok_or(GraphOlapError::NodeOverflow)
    }
}

#[derive(Debug, Clone)]
pub struct PerLabelGraph {
    partitions: Vec<(LabelSet, Vec<(String, String)>)>,
}

impl PerLabelGraph {
    pub fn from_snapshot_table(
        table: &SnapshotTable,
        src_property: &str,
        dst_property: &str,
    ) -> Result<Self, GraphOlapError> {
        let src_col = table
            .columns
            .iter()
            .find(|c| c.property.0 == src_property)
            .ok_or_else(|| GraphOlapError::MissingColumn(src_property.to_owned()))?;
        let dst_col = table
            .columns
            .iter()
            .find(|c| c.property.0 == dst_property)
            .ok_or_else(|| GraphOlapError::MissingColumn(dst_property.to_owned()))?;
        let ColumnValues::Text(src_vals) = &src_col.values else {
            return Err(GraphOlapError::NonTextColumn(src_property.to_owned()));
        };
        let ColumnValues::Text(dst_vals) = &dst_col.values else {
            return Err(GraphOlapError::NonTextColumn(dst_property.to_owned()));
        };
        let row_count = src_vals.len();
        if dst_vals.len() != row_count
            || (!table.row_labels.is_empty() && table.row_labels.len() != row_count)
        {
            return Err(GraphOlapError::RowLengthMismatch);
        }
        let col_label = label_join(&src_col.label, &dst_col.label);
        let mut grouped: BTreeMap<String, (LabelSet, Vec<(String, String)>)> = BTreeMap::new();

        for idx in 0..row_count {
            let (Some(src), Some(dst)) = (
                src_vals.get(idx).and_then(Option::as_deref),
                dst_vals.get(idx).and_then(Option::as_deref),
            ) else {
                continue;
            };
            let row_label = table
                .row_labels
                .get(idx)
                .map_or_else(|| col_label.clone(), |rl| label_join(rl, &col_label));
            let key = label_json(&row_label).map_err(GraphOlapError::LabelEncode)?;
            grouped
                .entry(key)
                .or_insert_with(|| (row_label, Vec::new()))
                .1
                .push((src.to_owned(), dst.to_owned()));
        }

        let partitions = grouped.into_values().collect();
        Ok(Self { partitions })
    }

    pub fn for_clearance(
        &self,
        clearance: &LabelSet,
        catalog: Option<&LabelCatalog>,
    ) -> Result<VisibleGraph, GraphOlapError> {
        let mut nodes = Vec::new();
        let mut node_ids = BTreeMap::new();
        let mut edges = Vec::new();
        let mut joined = LabelSet::default();
        for (part_label, part_edges) in &self.partitions {
            if !label_flows_to_in_catalog(catalog, part_label, clearance) {
                continue;
            }
            joined = label_join(&joined, part_label);
            for (src, dst) in part_edges {
                let u = intern_node(&mut nodes, &mut node_ids, src)?;
                let v = intern_node(&mut nodes, &mut node_ids, dst)?;
                edges.push((u, v));
            }
        }
        let csr = CsrGraph::from_edges(nodes.len(), &edges).ok_or(GraphOlapError::NodeOverflow)?;
        Ok(VisibleGraph {
            nodes,
            node_ids,
            csr,
            label: joined,
        })
    }

    pub fn reachable_from(
        &self,
        clearance: &LabelSet,
        catalog: Option<&LabelCatalog>,
        seeds: &[&str],
        max_visited: usize,
    ) -> Result<ReachabilityResult, GraphOlapError> {
        self.for_clearance(clearance, catalog)?
            .reachable_from(seeds, max_visited)
    }

    pub fn fraud_triangles(
        &self,
        clearance: &LabelSet,
        catalog: Option<&LabelCatalog>,
        max_triangles: usize,
    ) -> Result<TriangleResult, GraphOlapError> {
        self.for_clearance(clearance, catalog)?
            .directed_fraud_cycles(max_triangles)
    }
}

fn intern_node(
    nodes: &mut Vec<String>,
    node_ids: &mut BTreeMap<String, u32>,
    name: &str,
) -> Result<u32, GraphOlapError> {
    if let Some(&existing) = node_ids.get(name) {
        return Ok(existing);
    }
    let id = u32::try_from(nodes.len()).map_err(|_ovf| GraphOlapError::NodeOverflow)?;
    let owned = name.to_owned();
    nodes.push(owned.clone());
    node_ids.insert(owned, id);
    Ok(id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelledEntityRow {
    pub id: String,
    pub label: LabelSet,
    pub record: Record,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeReviewConflict {
    pub left_id: String,
    pub right_id: String,
    pub score: i64,
    pub blocking_left: String,
    pub blocking_right: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedHub {
    pub block_key: String,
    pub member_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityResolutionResult {
    pub clusters: Vec<Vec<String>>,
    pub review_conflicts: Vec<MergeReviewConflict>,
    pub skipped_hubs: Vec<SkippedHub>,
    pub label: LabelSet,
}

struct ClusterState {
    parent: Vec<usize>,
    members: Vec<Vec<usize>>,
}

impl ClusterState {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
            members: (0..len).map(|i| vec![i]).collect(),
        }
    }

    fn find(&mut self, mut node: usize) -> usize {
        while let Some(&p) = self.parent.get(node) {
            if p == node {
                return node;
            }
            if let Some(&gp) = self.parent.get(p)
                && let Some(slot) = self.parent.get_mut(node)
            {
                *slot = gp;
            }
            node = p;
        }
        node
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
        if let Some(slot) = self.parent.get_mut(hi) {
            *slot = lo;
        }
        let moved = self
            .members
            .get_mut(hi)
            .map_or_default(std::mem::take);
        if let Some(dst) = self.members.get_mut(lo) {
            dst.extend(moved);
        }
    }

    fn members_of(&self, root: usize) -> &[usize] {
        self.members.get(root).map_or(&[], Vec::as_slice)
    }
}

fn apply_normalizer(normalizer: &KeyNormalizer, raw: &str) -> Option<String> {
    match normalizer {
        KeyNormalizer::TaxId => normalize_tax_id(raw),
        KeyNormalizer::Email => normalize_email(raw),
        KeyNormalizer::EmailMailbox => normalize_email_mailbox(raw),
        KeyNormalizer::Iban => normalize_iban(raw),
        KeyNormalizer::Phone {
            default_country_code,
        } => normalize_e164_phone(raw, default_country_code),
    }
}

fn blocking_keys_for_row(profile: &AdmittedProfile, record: &Record) -> Vec<String> {
    let mut keys = Vec::new();
    for rule in &profile.profile().fields {
        let Some(raw) = record.get(&rule.field).and_then(Option::as_deref) else {
            continue;
        };
        let key = match &rule.comparison {
            Comparison::ExactHardKey { normalizer } => apply_normalizer(normalizer, raw),
            Comparison::PhoneticKey
            | Comparison::NormalizedText
            | Comparison::NormalizedLevenshtein { .. } => blocking_key(raw),
        };
        if let Some(norm) = key {
            keys.push(format!("{}:{norm}", rule.field));
        }
    }
    keys.sort();
    keys.dedup();
    keys
}

fn collect_block_candidates(
    profile: &AdmittedProfile,
    visible: &[&LabelledEntityRow],
    max_block_size: usize,
) -> (BTreeSet<(usize, usize)>, Vec<SkippedHub>) {
    let mut blocks: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, row) in visible.iter().enumerate() {
        for key in blocking_keys_for_row(profile, &row.record) {
            blocks.entry(key).or_default().push(idx);
        }
    }
    let mut skipped_hubs = Vec::new();
    let mut candidates: BTreeSet<(usize, usize)> = BTreeSet::new();
    for (block_key, members) in blocks {
        if members.len() > max_block_size {
            skipped_hubs.push(SkippedHub {
                block_key,
                member_count: members.len(),
            });
            continue;
        }
        for i in 0..members.len() {
            let Some(&a) = members.get(i) else {
                continue;
            };
            for &b in members.get(i.saturating_add(1)..).unwrap_or_default() {
                let pair = if a < b { (a, b) } else { (b, a) };
                candidates.insert(pair);
            }
        }
    }
    (candidates, skipped_hubs)
}

fn find_cluster_conflict(
    profile: &AdmittedProfile,
    visible: &[&LabelledEntityRow],
    dsu: &mut ClusterState,
    forbidden: &[(usize, usize)],
    ra: usize,
    rb: usize,
) -> Option<(usize, usize)> {
    for &(fl, fr) in forbidden {
        let rfl = dsu.find(fl);
        let rfr = dsu.find(fr);
        if (rfl == ra && rfr == rb) || (rfl == rb && rfr == ra) {
            return Some((fl, fr));
        }
    }
    if profile.profile().hard_key_conflict_blocks {
        let left_members = dsu.members_of(ra);
        let right_members = dsu.members_of(rb);
        for &la in left_members {
            let Some(row_la) = visible.get(la) else {
                continue;
            };
            for &rb_idx in right_members {
                let Some(row_rb) = visible.get(rb_idx) else {
                    continue;
                };
                if score_pair(profile, &row_la.record, &row_rb.record).hard_key_disagreed {
                    return Some((la, rb_idx));
                }
            }
        }
    }
    None
}

#[must_use]
pub fn resolve_entities_governed(
    profile: &AdmittedProfile,
    rows: &[LabelledEntityRow],
    clearance: &LabelSet,
    catalog: Option<&LabelCatalog>,
    min_score: i64,
    cannot_link: &BTreeSet<(String, String)>,
    max_block_size: usize,
) -> EntityResolutionResult {
    let mut visible: Vec<&LabelledEntityRow> = Vec::new();
    let mut joined_label = LabelSet::default();
    for row in rows {
        if label_flows_to_in_catalog(catalog, &row.label, clearance) {
            joined_label = label_join(&joined_label, &row.label);
            visible.push(row);
        }
    }
    visible.sort_by(|a, b| a.id.cmp(&b.id));

    let (candidates, skipped_hubs) = collect_block_candidates(profile, &visible, max_block_size);
    let mut scored_pairs: Vec<(i64, usize, usize)> = Vec::new();
    for (a, b) in candidates {
        let (Some(row_a), Some(row_b)) = (visible.get(a), visible.get(b)) else {
            continue;
        };
        let scored = score_pair(profile, &row_a.record, &row_b.record);
        if !scored.hard_key_disagreed && scored.total_score >= min_score {
            scored_pairs.push((scored.total_score, a, b));
        }
    }
    scored_pairs.sort_by(|x, y| y.0.cmp(&x.0).then_with(|| (x.1, x.2).cmp(&(y.1, y.2))));

    let id_to_idx: BTreeMap<&str, usize> = visible
        .iter()
        .enumerate()
        .map(|(i, row)| (row.id.as_str(), i))
        .collect();
    let forbidden: Vec<(usize, usize)> = cannot_link
        .iter()
        .filter_map(|(l, r)| {
            let li = *id_to_idx.get(l.as_str())?;
            let ri = *id_to_idx.get(r.as_str())?;
            Some((li, ri))
        })
        .collect();

    let mut dsu = ClusterState::new(visible.len());
    let mut review_conflicts = Vec::new();
    for (pair_score, a, b) in scored_pairs {
        let (Some(row_a), Some(row_b)) = (visible.get(a), visible.get(b)) else {
            continue;
        };
        let ra = dsu.find(a);
        let rb = dsu.find(b);
        if ra == rb {
            continue;
        }
        if let Some((fl, fr)) =
            find_cluster_conflict(profile, &visible, &mut dsu, &forbidden, ra, rb)
        {
            if let (Some(bl), Some(br)) = (visible.get(fl), visible.get(fr)) {
                review_conflicts.push(MergeReviewConflict {
                    left_id: row_a.id.clone(),
                    right_id: row_b.id.clone(),
                    score: pair_score,
                    blocking_left: bl.id.clone(),
                    blocking_right: br.id.clone(),
                });
            }
        } else {
            dsu.union(a, b);
        }
    }

    let mut grouped: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (idx, row) in visible.iter().enumerate() {
        let root = dsu.find(idx);
        grouped.entry(root).or_default().push(row.id.clone());
    }
    let mut clusters: Vec<Vec<String>> = grouped
        .into_values()
        .map(|mut members| {
            members.sort();
            members
        })
        .collect();
    clusters.sort();

    EntityResolutionResult {
        clusters,
        review_conflicts,
        skipped_hubs,
        label: joined_label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot_bus::SnapshotColumn;
    use norn_linkage::{FieldRule, KeyNormalizer, MatchProfile};

    fn label_with_level(level: u8) -> LabelSet {
        LabelSet {
            level,
            ..LabelSet::default()
        }
    }

    #[test]
    fn per_label_graph_enforces_ifc_noninterference_on_triangles_and_reachability() {
        let public = label_with_level(0);
        let secret = label_with_level(2);
        let table = SnapshotTable::new(
            "transfers",
            vec![
                public.clone(),
                public.clone(),
                public.clone(),
                public.clone(),
                secret.clone(),
                secret.clone(),
                secret.clone(),
                public.clone(),
            ],
            vec![
                SnapshotColumn::new(
                    "src",
                    public.clone(),
                    ColumnValues::Text(vec![
                        Some("a".to_owned()),
                        Some("b".to_owned()),
                        Some("c".to_owned()),
                        Some("c".to_owned()),
                        Some("d".to_owned()),
                        Some("e".to_owned()),
                        Some("hidden_x".to_owned()),
                        Some("e".to_owned()),
                    ]),
                ),
                SnapshotColumn::new(
                    "dst",
                    public.clone(),
                    ColumnValues::Text(vec![
                        Some("b".to_owned()),
                        Some("c".to_owned()),
                        Some("a".to_owned()),
                        Some("d".to_owned()),
                        Some("e".to_owned()),
                        Some("c".to_owned()),
                        Some("hidden_y".to_owned()),
                        Some("f".to_owned()),
                    ]),
                ),
            ],
        );

        let graph = PerLabelGraph::from_snapshot_table(&table, "src", "dst").expect("graph builds");
        let pub_vis = graph.for_clearance(&public, None).expect("public visible");
        let sec_vis = graph.for_clearance(&secret, None).expect("secret visible");
        assert!(pub_vis.node_count() < sec_vis.node_count());

        let hidden_probe = pub_vis
            .reachable_from(&["hidden_x"], 100)
            .expect("hidden probe");
        let nonexistent_probe = pub_vis
            .reachable_from(&["never_existed"], 100)
            .expect("nonexistent probe");
        assert!(hidden_probe.nodes.is_empty());
        assert_eq!(hidden_probe, nonexistent_probe);

        let pub_tri = pub_vis
            .directed_fraud_cycles(100)
            .expect("public triangles");
        assert_eq!(
            pub_tri.triangles,
            vec![["a".to_owned(), "b".to_owned(), "c".to_owned()]]
        );
        assert_eq!(pub_tri.label.level, 0);

        let sec_tri = sec_vis
            .directed_fraud_cycles(100)
            .expect("secret triangles");
        assert_eq!(
            sec_tri.triangles,
            vec![
                ["a".to_owned(), "b".to_owned(), "c".to_owned()],
                ["c".to_owned(), "d".to_owned(), "e".to_owned()],
            ]
        );
        assert_eq!(sec_tri.label.level, 2);

        let pub_reach = pub_vis
            .reachable_from(&["a", "b"], 100)
            .expect("public reach");
        assert_eq!(pub_reach.nodes, vec!["a", "b", "c", "d"]);
        assert_eq!(pub_reach.label.level, 0);

        let sec_reach = sec_vis
            .reachable_from(&["a", "b"], 100)
            .expect("secret reach");
        assert_eq!(sec_reach.nodes, vec!["a", "b", "c", "d", "e", "f"]);
        assert_eq!(sec_reach.label.level, 2);
    }

    #[test]
    fn governed_entity_resolution_quarantines_conflicts_and_caps_hubs() {
        let profile = MatchProfile {
            fields: vec![
                FieldRule {
                    field: "phone".to_owned(),
                    comparison: Comparison::ExactHardKey {
                        normalizer: KeyNormalizer::Phone {
                            default_country_code: "1".to_owned(),
                        },
                    },
                    agree_weight: 100,
                    disagree_weight: -50,
                },
                FieldRule {
                    field: "tax_id".to_owned(),
                    comparison: Comparison::ExactHardKey {
                        normalizer: KeyNormalizer::TaxId,
                    },
                    agree_weight: 100,
                    disagree_weight: -100,
                },
                FieldRule {
                    field: "name".to_owned(),
                    comparison: Comparison::NormalizedText,
                    agree_weight: 50,
                    disagree_weight: -10,
                },
            ],
            auto_review_threshold: 100,
            hard_key_conflict_blocks: true,
        }
        .admit()
        .expect("profile admits");

        let public = label_with_level(0);
        let secret = label_with_level(3);
        let mk = |id: &str, label: &LabelSet, phone: &str, tax: Option<&str>, name: &str| {
            let mut rec = BTreeMap::from([
                ("phone".to_owned(), Some(phone.to_owned())),
                ("name".to_owned(), Some(name.to_owned())),
            ]);
            if let Some(t) = tax {
                rec.insert("tax_id".to_owned(), Some(t.to_owned()));
            }
            LabelledEntityRow {
                id: id.to_owned(),
                label: label.clone(),
                record: rec,
            }
        };

        let rows = vec![
            mk("c1", &public, "+1-555-010-1000", Some("TAX-111"), "Entity One"),
            mk("c2", &public, "+1 (555) 010-1000", None, "Entity One"),
            mk("c3", &public, "+1-555-010-1000", Some("TAX-222"), "Entity One"),
            mk("c4", &secret, "+1-555-010-1000", Some("TAX-111"), "Entity One"),
            mk("h1", &public, "+1-800-555-9999", None, "Desk Hub"),
            mk("h2", &public, "+1-800-555-9999", None, "Desk Hub"),
            mk("h3", &public, "+1-800-555-9999", None, "Desk Hub"),
            mk("h4", &public, "+1-800-555-9999", None, "Desk Hub"),
        ];
        let cannot_link = BTreeSet::new();

        let res = resolve_entities_governed(&profile, &rows, &public, None, 100, &cannot_link, 3);
        assert_eq!(res.label.level, 0);
        assert_eq!(
            res.clusters,
            vec![
                vec!["c1".to_owned(), "c2".to_owned()],
                vec!["c3".to_owned()],
                vec!["h1".to_owned()],
                vec!["h2".to_owned()],
                vec!["h3".to_owned()],
                vec!["h4".to_owned()],
            ]
        );
        assert_eq!(res.review_conflicts.len(), 1);
        assert_eq!(res.skipped_hubs.len(), 2);
    }
}
