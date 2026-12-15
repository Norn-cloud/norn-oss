//! Rare-feature prefix index followed by typed slot and ordered-tree comparison.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactKind, JsonValue};

use crate::structural::normalizer::{CanonicalNormalizer, NormExpr};

use super::index::{Bundle, Document, get, items, members, string, table_rows};
use super::{Diagnostic, DiagnosticSeverity, HygieneConfig, Span, finding, warning};

pub(super) fn check(
    bundle: &Bundle<'_>,
    config: &HygieneConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    objects(bundle, config, diagnostics);
    actions(bundle, config, diagnostics);
    branches(bundle, threshold(config.branch_similarity), diagnostics);
}

fn threshold(v: f64) -> f64 {
    if v > 0.0 && v <= 1.0 { v } else { 0.85 }
}

fn numeric_size(size: usize) -> f64 {
    f64::from(u32::try_from(size).unwrap_or(u32::MAX))
}

fn candidates<K: Ord>(
    features: &[BTreeSet<K>],
    minimum: f64,
    mut emit: impl FnMut(usize, usize, f64),
) {
    let mut freq = BTreeMap::<&K, usize>::new();
    for set in features {
        for f in set {
            let c = freq.entry(f).or_default();
            *c = c.saturating_add(1);
        }
    }
    let mut inverted = BTreeMap::<&K, Vec<(usize, &BTreeSet<K>)>>::new();
    for (right, set) in features.iter().enumerate().filter(|(_, s)| !s.is_empty()) {
        let mut seen = BTreeSet::new();
        for f in rare_prefix(set, &freq, minimum) {
            let posting = inverted.entry(f).or_default();
            for &(left, other) in posting.iter() {
                let small = numeric_size(set.len().min(other.len()));
                let large = numeric_size(set.len().max(other.len()));
                if small / large < minimum || !seen.insert(left) {
                    continue;
                }
                let shared = set.intersection(other).count();
                let union = set.len().saturating_add(other.len()).saturating_sub(shared);
                let overlap = numeric_size(shared) / numeric_size(union);
                if overlap >= minimum {
                    emit(left, right, overlap);
                }
            }
            posting.push((right, set));
        }
    }
}

fn rare_prefix<'a, K: Ord>(
    set: &'a BTreeSet<K>,
    freq: &BTreeMap<&K, usize>,
    minimum: f64,
) -> impl Iterator<Item = &'a K> {
    let mut ordered: Vec<_> = set.iter().collect();
    ordered.sort_unstable_by_key(|f| (freq.get(f).copied().unwrap_or_default(), *f));
    let size = set.len();
    let required = (minimum * numeric_size(size)).max(1.0).next_down();
    ordered
        .into_iter()
        .enumerate()
        .take_while(move |(off, _)| numeric_size(size.saturating_sub(*off)) >= required)
        .map(|(_, f)| f)
}

fn objects(bundle: &Bundle<'_>, config: &HygieneConfig, diagnostics: &mut Vec<Diagnostic>) {
    let objs: Vec<_> = bundle
        .documents
        .iter()
        .filter_map(|d| Some((d, d.object()?)))
        .collect();
    let features: Vec<BTreeSet<_>> = objs
        .iter()
        .map(|(_, o)| {
            o.properties
                .iter()
                .filter_map(|p| Some((p.id, property_type_key(get(p.declaration, "type")?)?)))
                .collect()
        })
        .collect();
    candidates(
        &features,
        threshold(config.object_similarity),
        |l, r, score| {
            let (Some((ld, left)), Some((rd, right))) = (objs.get(l), objs.get(r)) else {
                return;
            };
            if left.name == right.name
                || is_distinct_pair(
                    left.root,
                    &ld.payload,
                    &[left.name, ld.id],
                    right.root,
                    &rd.payload,
                    &[right.name, rd.id],
                    &config.distinct_from,
                )
            {
                return;
            }
            diagnostics.push(warning(
            ld.id,
            "NORN-HYGIENE-NEAR-DUPLICATE-OBJECT",
            left.path,
            format!(
                "Object types `{}` and `{}` (`{}`) share {:.0}% typed property overlap. Consider unifying them or using an ObjectTypeExtension.",
                left.name,
                right.name,
                rd.id,
                score * 100.0
            ),
        ));
        },
    );
}

fn has_waiver_entries(container: &JsonValue, targets: &[&str]) -> bool {
    items(container, "distinctFrom").iter().any(|w| {
        string(w, "target").is_some_and(|t| targets.contains(&t))
            && string(w, "reason").is_some_and(|r| !r.trim().is_empty())
    })
}

fn has_hygiene_waiver(container: &JsonValue, targets: &[&str]) -> bool {
    let Some(ext) = get(container, "extensions") else {
        return false;
    };
    ["hygiene/1.0.0", "norn.structural/1"]
        .into_iter()
        .filter_map(|s| get(ext, s))
        .any(|s| has_waiver_entries(s, targets))
        || get(ext, super::actions::V2_EXT).is_some_and(|v2| {
            has_waiver_entries(v2, targets)
                || get(v2, "action").is_some_and(|a| has_waiver_entries(a, targets))
                || get(v2, "object").is_some_and(|o| has_waiver_entries(o, targets))
        })
}

fn is_distinct_pair(
    l_root: &JsonValue,
    l_pay: &JsonValue,
    l_names: &[&str],
    r_root: &JsonValue,
    r_pay: &JsonValue,
    r_names: &[&str],
    configured: &BTreeSet<(String, String)>,
) -> bool {
    let waived = |root, pay, targets| {
        has_waiver_entries(root, targets)
            || has_hygiene_waiver(root, targets)
            || has_hygiene_waiver(pay, targets)
    };
    waived(l_root, l_pay, r_names)
        || waived(r_root, r_pay, l_names)
        || l_names.iter().any(|&l| {
            r_names.iter().any(|&r| {
                configured.contains(&(l.to_owned(), r.to_owned()))
                    || configured.contains(&(r.to_owned(), l.to_owned()))
            })
        })
}

fn property_type_key(decl: &JsonValue) -> Option<String> {
    let mut norm = decl.clone();
    if let JsonValue::Object(spec) = &mut norm
        && let Some(JsonValue::Array(vals)) = spec.get_mut("values")
        && vals
            .iter()
            .all(|v| v.as_string().is_some() || string(v, "value").is_some())
    {
        let mut lits: Vec<_> = vals
            .iter()
            .filter_map(|v| {
                v.as_string()
                    .or_else(|| string(v, "value"))
                    .map(str::to_owned)
            })
            .collect();
        lits.sort_unstable();
        *vals = lits.into_iter().map(JsonValue::String).collect();
    }
    serde_json::to_string(&norm).ok()
}

fn actions(bundle: &Bundle<'_>, config: &HygieneConfig, diagnostics: &mut Vec<Diagnostic>) {
    let minimum = threshold(config.mutation_similarity);
    let objs = super::actions::objects(bundle);
    let mut targets = BTreeMap::<&str, Vec<_>>::new();
    for doc in &bundle.documents {
        if doc.action_id().is_some()
            && let Some(t) = super::actions::target(&doc.payload)
        {
            targets.entry(t).or_default().push(doc);
        }
    }
    for (target, docs) in targets {
        let features: Vec<_> = docs
            .iter()
            .map(|d| super::actions::fields(&d.payload))
            .collect();
        let gates: Vec<_> = docs
            .iter()
            .map(|d| super::actions::gates(d, &objs))
            .collect();
        if gates.iter().all(BTreeMap::is_empty) {
            continue;
        }
        candidates(&features, minimum, |l, r, score| {
            let (Some(ld), Some(rd)) = (docs.get(l), docs.get(r)) else {
                return;
            };
            let ln = [ld.id, ld.action_id().unwrap_or(ld.id)];
            let rn = [rd.id, rd.action_id().unwrap_or(rd.id)];
            if ld.id == rd.id
                || is_distinct_pair(
                    &ld.payload,
                    &ld.payload,
                    &ln,
                    &rd.payload,
                    &rd.payload,
                    &rn,
                    &config.distinct_from,
                )
            {
                return;
            }
            for (wi, si) in [(l, r), (r, l)] {
                let (Some(wg), Some(sg), Some(weak), Some(strong)) =
                    (gates.get(wi), gates.get(si), docs.get(wi), docs.get(si))
                else {
                    continue;
                };
                let missing: Vec<_> = sg
                    .keys()
                    .filter(|g| !wg.contains_key(*g))
                    .cloned()
                    .collect();
                if !missing.is_empty() {
                    diagnostics.push(finding(
                        weak.id,
                        "NORN-HYGIENE-MISSING-GUARD",
                        DiagnosticSeverity::Error,
                        Span::pointer("/payload"),
                        format!(
                            "Action `{}` overlaps `{}` on {:.0}% of mutation fields on `{target}` and omits {}",
                            weak.action_id().unwrap_or(weak.id),
                            strong.action_id().unwrap_or(strong.id),
                            score * 100.0,
                            missing.join(", ")
                        ),
                    ));
                }
            }
        });
    }
}

struct Branch<'a> {
    document: &'a Document<'a>,
    path: String,
    name: String,
    tree: Tree,
}

fn branches(bundle: &Bundle<'_>, minimum: f64, diagnostics: &mut Vec<Diagnostic>) {
    let mut groups = BTreeMap::<&str, Vec<Branch<'_>>>::new();
    for doc in &bundle.documents {
        if doc.kind != ArtifactKind::Rule {
            continue;
        }
        let pay = &doc.payload;
        let group = if doc.flow() { "flow" } else { "decision" };
        for (node, content, ri, row) in table_rows(pay) {
            let id = string(row, "_id").filter(|s| !s.is_empty());
            if group == "flow" && id == Some("otherwise") {
                continue;
            }
            let mut slots = BTreeMap::new();
            for role in ["inputs", "outputs"] {
                for (ci, col) in items(content, role).iter().enumerate() {
                    let Some(cell) = string(col, "id").and_then(|id| get(row, id)) else {
                        continue;
                    };
                    let key = string(col, "field")
                        .map_or_else(|| format!("{role}:{ci}"), |f| format!("{role}:{f}"));
                    let tree = cell
                        .as_string()
                        .map_or_else(|| Tree::json(cell), Tree::expression);
                    slots.insert((key, ci), tree);
                }
            }
            if !slots.is_empty() {
                groups.entry(group).or_default().push(Branch {
                    document: doc,
                    path: format!("/payload/graph/nodes/{node}/content/rules/{ri}"),
                    name: id.map_or_else(|| ri.to_string(), str::to_owned),
                    tree: Tree::new(
                        group,
                        slots.into_iter().map(|((k, _), t)| t.slot(&k)).collect(),
                    ),
                });
            }
        }
        if let Some(dec) = get(pay, "decision") {
            for (i, row) in items(dec, "rows").iter().enumerate() {
                let kids = members(row)
                    .filter(|(k, _)| matches!(*k, "when" | "output"))
                    .map(|(k, v)| Tree::json(v).slot(k))
                    .collect();
                groups.entry("decision").or_default().push(Branch {
                    document: doc,
                    path: format!("/payload/decision/rows/{i}"),
                    name: string(row, "rowId").map_or_else(|| i.to_string(), str::to_owned),
                    tree: Tree::new("decision", kids),
                });
            }
        }
        for (i, step) in items(pay, "steps")
            .iter()
            .enumerate()
            .filter(|_| doc.flow())
        {
            let kids = members(step)
                .filter(|(k, _)| !matches!(*k, "id" | "name" | "description" | "title"))
                .map(|(k, v)| Tree::json(v).slot(k))
                .collect();
            groups.entry("flow").or_default().push(Branch {
                document: doc,
                path: format!("/payload/steps/{i}"),
                name: string(step, "id").map_or_else(|| i.to_string(), str::to_owned),
                tree: Tree::new("flow", kids),
            });
        }
    }
    let lower = (minimum / (2.0 - minimum)).next_down().max(0.0);
    for group in groups.into_values().filter(|g| g.len() > 1) {
        let features: Vec<_> = group.iter().map(|b| b.tree.features()).collect();
        candidates(&features, lower, |l, r, _| {
            let (Some(left), Some(right)) = (group.get(l), group.get(r)) else {
                return;
            };
            let size = left.tree.size.max(right.tree.size);
            let score = numeric_size(size.saturating_sub(left.tree.distance(&right.tree)))
                / numeric_size(size);
            if score >= minimum {
                diagnostics.push(warning(
                    left.document.id,
                    "NORN-HYGIENE-DUPLICATE-FLOW-BRANCH",
                    &left.path,
                    format!(
                        "Branch `{}` is {:.0}% structurally similar to `{}` at {} in `{}`",
                        left.name,
                        score * 100.0,
                        right.name,
                        right.path,
                        right.document.id
                    ),
                ));
            }
        });
    }
}

struct Tree {
    label: String,
    slot: Option<String>,
    children: Vec<Self>,
    size: usize,
}

impl Tree {
    fn new(label: impl Into<String>, children: Vec<Self>) -> Self {
        let size = children
            .iter()
            .fold(1_usize, |s, c| s.saturating_add(c.size));
        Self {
            label: label.into(),
            slot: None,
            children,
            size,
        }
    }

    fn slot(mut self, slot: &str) -> Self {
        self.slot = Some(slot.to_owned());
        self
    }

    fn json(value: &JsonValue) -> Self {
        match value {
            JsonValue::Object(_) => Self::new(
                "record",
                members(value).map(|(k, v)| Self::json(v).slot(k)).collect(),
            ),
            JsonValue::Array(items) => Self::new("list", items.iter().map(Self::json).collect()),
            JsonValue::String(v) => Self::new(format!("text:{v}"), Vec::new()),
            JsonValue::Number(v) => Self::new(format!("number:{v}"), Vec::new()),
            JsonValue::Bool(v) => Self::new(format!("bool:{v}"), Vec::new()),
            JsonValue::Null => Self::new("null", Vec::new()),
        }
    }

    fn expression(source: &str) -> Self {
        let norm = CanonicalNormalizer::normalize(source);
        let names = norm.var_map.iter().map(|(n, &s)| (s, n.as_str())).collect();
        Self::expr_tree(&norm.expr, &names)
    }

    fn expr_tree(expr: &NormExpr, names: &BTreeMap<usize, &str>) -> Self {
        let kids = |es: &[NormExpr]| es.iter().map(|e| Self::expr_tree(e, names)).collect();
        let bin = |l, a, b| {
            Self::new(
                l,
                vec![Self::expr_tree(a, names), Self::expr_tree(b, names)],
            )
        };
        match expr {
            NormExpr::And(xs) => Self::new("and", kids(xs)),
            NormExpr::Or(xs) => Self::new("or", kids(xs)),
            NormExpr::Add(xs) => Self::new("add", kids(xs)),
            NormExpr::Mul(xs) => Self::new("multiply", kids(xs)),
            NormExpr::Call(n, args) => Self::new(format!("call:{n}"), kids(args)),
            NormExpr::Not(c) => Self::new("not", vec![Self::expr_tree(c, names)]),
            NormExpr::Neg(c) => Self::new("negate", vec![Self::expr_tree(c, names)]),
            NormExpr::Eq(l, r) => bin("equal", l, r),
            NormExpr::Ne(l, r) => bin("not-equal", l, r),
            NormExpr::Lt(l, r) => bin("less", l, r),
            NormExpr::Le(l, r) => bin("less-or-equal", l, r),
            NormExpr::Var(id) => Self::new(
                format!("field:{}", names.get(id).copied().unwrap_or_default()),
                Vec::new(),
            ),
            NormExpr::Raw(s) => Self::new(format!("source:{}", s.trim()), Vec::new()),
            NormExpr::Str(v) => Self::new(format!("text:{v}"), Vec::new()),
            NormExpr::Bool(v) => Self::new(format!("bool:{v}"), Vec::new()),
            NormExpr::Int(v) => Self::new(format!("number:{v}"), Vec::new()),
            NormExpr::Null => Self::new("null", Vec::new()),
        }
    }

    fn features(&self) -> BTreeSet<(Option<&str>, &str, usize)> {
        let mut counts = BTreeMap::new();
        let mut pending = vec![self];
        while let Some(node) = pending.pop() {
            let c = counts
                .entry((node.slot.as_deref(), node.label.as_str()))
                .or_insert(0_usize);
            *c = c.saturating_add(1);
            pending.extend(&node.children);
        }
        counts
            .into_iter()
            .flat_map(|((slot, label), n)| (0..n).map(move |i| (slot, label, i)))
            .collect()
    }

    fn distance(&self, other: &Self) -> usize {
        let sub = self.size.saturating_add(other.size);
        if self.slot != other.slot {
            return sub;
        }
        let relabel = usize::from(self.label != other.label);
        if self.children.is_empty() || other.children.is_empty() {
            return relabel.saturating_add(sub.saturating_sub(2));
        }
        let mut first_col = 0_usize;
        let mut sum = 0_usize;
        let mut costs: Vec<_> = other
            .children
            .iter()
            .map(|c| {
                sum = sum.saturating_add(c.size);
                sum
            })
            .collect();
        for left in &self.children {
            let mut diag = first_col;
            first_col = first_col.saturating_add(left.size);
            let mut prev = first_col;
            for (above, right) in costs.iter_mut().zip(&other.children) {
                let cur = above
                    .saturating_add(left.size)
                    .min(prev.saturating_add(right.size))
                    .min(diag.saturating_add(left.distance(right)));
                diag = *above;
                *above = cur;
                prev = cur;
            }
        }
        relabel.saturating_add(costs.last().copied().unwrap_or_default())
    }
}
