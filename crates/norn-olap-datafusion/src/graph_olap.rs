use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_datalog::kernel::bitset::{DenseMatrix, MAX_DENSE_NODES};
use norn_datalog::kernel::csr::CsrGraph;
use norn_datalog::kernel::leapfrog::find_triangles_wcoj;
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
pub struct PerLabelGraph {
    nodes: Vec<String>,
    node_ids: BTreeMap<String, u32>,
    partitions: Vec<(LabelSet, CsrGraph)>,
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
        let mut nodes = Vec::new();
        let mut node_ids = BTreeMap::new();
        let mut grouped: BTreeMap<String, (LabelSet, Vec<(u32, u32)>)> = BTreeMap::new();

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
            let u = intern_node(&mut nodes, &mut node_ids, src)?;
            let v = intern_node(&mut nodes, &mut node_ids, dst)?;
            grouped
                .entry(key)
                .or_insert_with(|| (row_label, Vec::new()))
                .1
                .push((u, v));
        }

        let node_count = nodes.len();
        let mut partitions = Vec::with_capacity(grouped.len());
        for (_, (label, edges)) in grouped {
            let csr =
                CsrGraph::from_edges(node_count, &edges).ok_or(GraphOlapError::NodeOverflow)?;
            partitions.push((label, csr));
        }
        Ok(Self {
            nodes,
            node_ids,
            partitions,
        })
    }

    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    #[must_use]
    pub fn partition_count(&self) -> usize {
        self.partitions.len()
    }

    fn visible_csr(
        &self,
        clearance: &LabelSet,
        catalog: Option<&LabelCatalog>,
    ) -> Result<(CsrGraph, LabelSet), GraphOlapError> {
        let mut edges = Vec::new();
        let mut joined = LabelSet::default();
        for (part_label, csr) in &self.partitions {
            if !label_flows_to_in_catalog(catalog, part_label, clearance) {
                continue;
            }
            joined = label_join(&joined, part_label);
            for u in 0..csr.nodes() {
                let u32_u = u32::try_from(u).map_err(|_ovf| GraphOlapError::NodeOverflow)?;
                for &v in csr.neighbors(u) {
                    edges.push((u32_u, v));
                }
            }
        }
        let csr =
            CsrGraph::from_edges(self.nodes.len(), &edges).ok_or(GraphOlapError::NodeOverflow)?;
        Ok((csr, joined))
    }

    pub fn reachable_from(
        &self,
        clearance: &LabelSet,
        catalog: Option<&LabelCatalog>,
        seeds: &[&str],
        max_visited: usize,
    ) -> Result<ReachabilityResult, GraphOlapError> {
        let (csr, label) = self.visible_csr(clearance, catalog)?;
        let mut seed_ids = Vec::new();
        for &seed in seeds {
            if let Some(&id) = self.node_ids.get(seed) {
                seed_ids.push(id);
            }
        }
        let reached_ids = if self.nodes.len() <= MAX_DENSE_NODES && seed_ids.len() > 1 {
            reachable_dense(&csr, &seed_ids, max_visited)?
        } else {
            csr.reachable_from(&seed_ids, max_visited)
                .ok_or(GraphOlapError::BudgetExceeded)?
        };
        let mut out = Vec::with_capacity(reached_ids.len());
        for id in reached_ids {
            let idx = usize::try_from(id).map_err(|_ovf| GraphOlapError::NodeOverflow)?;
            if let Some(name) = self.nodes.get(idx) {
                out.push(name.clone());
            }
        }
        out.sort();
        out.dedup();
        Ok(ReachabilityResult { nodes: out, label })
    }

    pub fn fraud_triangles(
        &self,
        clearance: &LabelSet,
        catalog: Option<&LabelCatalog>,
        max_triangles: usize,
    ) -> Result<TriangleResult, GraphOlapError> {
        let (csr, label) = self.visible_csr(clearance, catalog)?;
        let raw = find_triangles_wcoj(&csr, max_triangles).ok_or(GraphOlapError::BudgetExceeded)?;
        let mut triangles = Vec::with_capacity(raw.len());
        for [a, b, c] in raw {
            let mut names = [self.node_name(a)?, self.node_name(b)?, self.node_name(c)?];
            names.sort();
            triangles.push(names);
        }
        triangles.sort();
        triangles.dedup();
        Ok(TriangleResult { triangles, label })
    }

    fn node_name(&self, id: u32) -> Result<String, GraphOlapError> {
        let idx = usize::try_from(id).map_err(|_ovf| GraphOlapError::NodeOverflow)?;
        self.nodes
            .get(idx)
            .cloned()
            .ok_or(GraphOlapError::NodeOverflow)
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

fn reachable_dense(
    csr: &CsrGraph,
    seeds: &[u32],
    max_visited: usize,
) -> Result<Vec<u32>, GraphOlapError> {
    let n = csr.nodes();
    let mut dense = DenseMatrix::new(n).ok_or(GraphOlapError::NodeOverflow)?;
    for u in 0..n {
        for &v in csr.neighbors(u) {
            let v_idx = usize::try_from(v).map_err(|_ovf| GraphOlapError::NodeOverflow)?;
            dense.insert(u, v_idx);
        }
    }
    dense.transitive_closure();
    let mut seen = BTreeSet::new();
    for &seed in seeds {
        let s_idx = usize::try_from(seed).map_err(|_ovf| GraphOlapError::NodeOverflow)?;
        seen.insert(seed);
        if seen.len() > max_visited {
            return Err(GraphOlapError::BudgetExceeded);
        }
        for dst in 0..n {
            if dense.contains(s_idx, dst) {
                let d32 = u32::try_from(dst).map_err(|_ovf| GraphOlapError::NodeOverflow)?;
                seen.insert(d32);
                if seen.len() > max_visited {
                    return Err(GraphOlapError::BudgetExceeded);
                }
            }
        }
    }
    Ok(seen.into_iter().collect())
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

struct DisjointSet {
    parent: Vec<usize>,
}

impl DisjointSet {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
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

    let mut dsu = DisjointSet::new(visible.len());
    let mut review_conflicts = Vec::new();
    for (a, b) in candidates {
        let (Some(row_a), Some(row_b)) = (visible.get(a), visible.get(b)) else {
            continue;
        };
        let scored = score_pair(profile, &row_a.record, &row_b.record);
        if scored.hard_key_disagreed || scored.total_score < min_score {
            continue;
        }
        let ra = dsu.find(a);
        let rb = dsu.find(b);
        if ra == rb {
            continue;
        }
        let conflict = forbidden.iter().find_map(|&(fl, fr)| {
            let rfl = dsu.find(fl);
            let rfr = dsu.find(fr);
            ((rfl == ra && rfr == rb) || (rfl == rb && rfr == ra)).then_some((fl, fr))
        });
        if let Some((fl, fr)) = conflict {
            if let (Some(bl), Some(br)) = (visible.get(fl), visible.get(fr)) {
                review_conflicts.push(MergeReviewConflict {
                    left_id: row_a.id.clone(),
                    right_id: row_b.id.clone(),
                    score: scored.total_score,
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
                        Some("f".to_owned()),
                    ]),
                ),
            ],
        );

        let graph = PerLabelGraph::from_snapshot_table(&table, "src", "dst").expect("graph builds");
        assert_eq!(graph.partition_count(), 2);

        let pub_tri = graph
            .fraud_triangles(&public, None, 100)
            .expect("public triangles");
        assert_eq!(
            pub_tri.triangles,
            vec![["a".to_owned(), "b".to_owned(), "c".to_owned()]]
        );
        assert_eq!(pub_tri.label.level, 0);

        let sec_tri = graph
            .fraud_triangles(&secret, None, 100)
            .expect("secret triangles");
        assert_eq!(
            sec_tri.triangles,
            vec![
                ["a".to_owned(), "b".to_owned(), "c".to_owned()],
                ["c".to_owned(), "d".to_owned(), "e".to_owned()],
            ]
        );
        assert_eq!(sec_tri.label.level, 2);

        let pub_reach = graph
            .reachable_from(&public, None, &["a", "b"], 100)
            .expect("public reach");
        assert_eq!(pub_reach.nodes, vec!["a", "b", "c", "d"]);
        assert_eq!(pub_reach.label.level, 0);

        let sec_reach = graph
            .reachable_from(&secret, None, &["a", "b"], 100)
            .expect("secret reach");
        assert_eq!(sec_reach.nodes, vec!["a", "b", "c", "d", "e", "f"]);
        assert_eq!(sec_reach.label.level, 2);
    }

    #[test]
    fn governed_entity_resolution_quarantines_cannot_link_and_caps_hubs() {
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
        let mk = |id: &str, label: &LabelSet, phone: &str, name: &str| LabelledEntityRow {
            id: id.to_owned(),
            label: label.clone(),
            record: BTreeMap::from([
                ("phone".to_owned(), Some(phone.to_owned())),
                ("name".to_owned(), Some(name.to_owned())),
            ]),
        };

        let rows = vec![
            mk("c1", &public, "+1-555-010-1000", "Alice Smith"),
            mk("c2", &public, "+1 (555) 010-1000", "Alice Smith"),
            mk("c3", &public, "+1-555-010-1000", "Alice Smith"),
            mk("c4", &secret, "+1-555-010-1000", "Alice Smith"),
            mk("h1", &public, "+1-800-555-9999", "Bank Desk"),
            mk("h2", &public, "+1-800-555-9999", "Bank Desk"),
            mk("h3", &public, "+1-800-555-9999", "Bank Desk"),
            mk("h4", &public, "+1-800-555-9999", "Bank Desk"),
        ];
        let cannot_link = BTreeSet::from([("c1".to_owned(), "c3".to_owned())]);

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
        assert_eq!(res.review_conflicts.len(), 2);
        assert_eq!(res.skipped_hubs.len(), 2);
    }
}
