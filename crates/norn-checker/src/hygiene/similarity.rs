//! Rare-feature prefix index followed by typed slot and tree comparison.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactKind, JsonValue};

use super::index::{Bundle, Document, get, items, members, string, table_rows};
use super::tree::Tree;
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

fn threshold(value: f64) -> f64 {
    if value > 0.0 && value <= 1.0 {
        value
    } else {
        0.85
    }
}

/// `AllPairs` prefix filter. Globally ordering features by increasing frequency
/// keeps ubiquitous slots out of the index whenever rarer slots suffice.
/// A pair at or above Jaccard t must share at least one prefix token.
fn candidates<K: Ord>(
    features: &[BTreeSet<K>],
    minimum: f64,
    mut emit: impl FnMut(usize, usize, f64),
) {
    let mut frequency = BTreeMap::<&K, usize>::new();
    for set in features {
        for feature in set {
            let count = frequency.entry(feature).or_default();
            *count = count.saturating_add(1);
        }
    }
    let mut inverted = BTreeMap::<&K, Vec<(usize, &BTreeSet<K>)>>::new();
    for (right, set) in features
        .iter()
        .enumerate()
        .filter(|(_, set)| !set.is_empty())
    {
        let ordered = rare_prefix(set, &frequency, minimum);
        let mut seen = BTreeSet::new();
        for feature in ordered {
            let posting = inverted.entry(feature).or_default();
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

/// Keep the shortest complete prefix, ordered by global token frequency.
fn rare_prefix<'a, K: Ord>(
    set: &'a BTreeSet<K>,
    frequency: &BTreeMap<&K, usize>,
    minimum: f64,
) -> impl Iterator<Item = &'a K> {
    let mut ordered: Vec<_> = set.iter().collect();
    ordered.sort_unstable_by_key(|feature| {
        (
            frequency.get(feature).copied().unwrap_or_default(),
            *feature,
        )
    });
    let size = set.len();
    let required = (minimum * numeric_size(size)).max(1.0).next_down();
    ordered
        .into_iter()
        .enumerate()
        .take_while(move |(offset, _)| numeric_size(size.saturating_sub(*offset)) >= required)
        .map(|(_, feature)| feature)
}

fn objects(bundle: &Bundle<'_>, config: &HygieneConfig, diagnostics: &mut Vec<Diagnostic>) {
    let objects: Vec<_> = bundle
        .documents
        .iter()
        .filter_map(|document| Some((document, document.object()?)))
        .collect();
    let features: Vec<BTreeSet<_>> = objects
        .iter()
        .map(|(_, object)| {
            object
                .properties
                .iter()
                .filter_map(|property| {
                    let declaration = get(property.declaration, "type")?;
                    let ty = property_type_key(declaration)?;
                    Some((property.id, ty))
                })
                .collect()
        })
        .collect();
    candidates(
        &features,
        threshold(config.object_similarity),
        |left, right, score| {
            let (Some((left_doc, left)), Some((right_doc, right))) =
                (objects.get(left), objects.get(right))
            else {
                return;
            };
            let left_names = [left.name, left_doc.id];
            let right_names = [right.name, right_doc.id];
            if left.name == right.name
                || is_distinct_pair(
                    left.root,
                    &left_doc.payload,
                    &left_names,
                    right.root,
                    &right_doc.payload,
                    &right_names,
                    &config.distinct_from,
                )
            {
                return;
            }
            diagnostics.push(warning(
                left_doc.id,
                "NORN-HYGIENE-NEAR-DUPLICATE-OBJECT",
                left.path,
                format!(
                    "Object types `{}` and `{}` (`{}`) share {:.0}% typed property overlap. \
                     Consider unifying them or using an ObjectTypeExtension.",
                    left.name,
                    right.name,
                    right_doc.id,
                    score * 100.0
                ),
            ));
        },
    );
}

fn has_waiver_entries(container: &JsonValue, targets: &[&str]) -> bool {
    items(container, "distinctFrom").iter().any(|waiver| {
        string(waiver, "target").is_some_and(|target| targets.contains(&target))
            && string(waiver, "reason").is_some_and(|reason| !reason.trim().is_empty())
    })
}

fn has_hygiene_waiver(container: &JsonValue, targets: &[&str]) -> bool {
    let Some(extensions) = get(container, "extensions") else {
        return false;
    };
    ["hygiene/1.0.0", "norn.structural/1"]
        .into_iter()
        .filter_map(|slot| get(extensions, slot))
        .any(|slot| has_waiver_entries(slot, targets))
        || get(extensions, super::actions::V2_EXT).is_some_and(|v2| {
            has_waiver_entries(v2, targets)
                || get(v2, "action").is_some_and(|action| has_waiver_entries(action, targets))
                || get(v2, "object").is_some_and(|object| has_waiver_entries(object, targets))
        })
}

fn has_distinct_waiver(root: &JsonValue, payload: &JsonValue, targets: &[&str]) -> bool {
    has_waiver_entries(root, targets)
        || has_hygiene_waiver(root, targets)
        || has_hygiene_waiver(payload, targets)
}

fn is_distinct_pair(
    left_root: &JsonValue,
    left_payload: &JsonValue,
    left_names: &[&str],
    right_root: &JsonValue,
    right_payload: &JsonValue,
    right_names: &[&str],
    configured: &BTreeSet<(String, String)>,
) -> bool {
    if has_distinct_waiver(left_root, left_payload, right_names)
        || has_distinct_waiver(right_root, right_payload, left_names)
    {
        return true;
    }
    left_names.iter().any(|&left| {
        right_names.iter().any(|&right| {
            configured.contains(&(left.to_owned(), right.to_owned()))
                || configured.contains(&(right.to_owned(), left.to_owned()))
        })
    })
}

fn property_type_key(declaration: &JsonValue) -> Option<String> {
    let mut normalized = declaration.clone();
    if let JsonValue::Object(spec) = &mut normalized
        && let Some(JsonValue::Array(values)) = spec.get_mut("values")
        && values
            .iter()
            .all(|value| value.as_string().is_some() || string(value, "value").is_some())
    {
        let mut literals: Vec<_> = values
            .iter()
            .filter_map(|value| {
                value
                    .as_string()
                    .or_else(|| string(value, "value"))
                    .map(str::to_owned)
            })
            .collect();
        literals.sort_unstable();
        *values = literals.into_iter().map(JsonValue::String).collect();
    }
    serde_json::to_string(&normalized).ok()
}

fn actions(bundle: &Bundle<'_>, config: &HygieneConfig, diagnostics: &mut Vec<Diagnostic>) {
    let minimum = threshold(config.mutation_similarity);
    let objects = super::actions::objects(bundle);
    let mut targets = BTreeMap::<&str, Vec<_>>::new();
    for document in &bundle.documents {
        if document.action_id().is_some()
            && let Some(target) = super::actions::target(&document.payload)
        {
            targets.entry(target).or_default().push(document);
        }
    }
    for (target, documents) in targets {
        let features: Vec<_> = documents
            .iter()
            .map(|document| super::actions::fields(&document.payload))
            .collect();
        let gates: Vec<_> = documents
            .iter()
            .map(|document| super::actions::gates(document, &objects))
            .collect();
        if gates.iter().all(BTreeMap::is_empty) {
            continue;
        }
        candidates(&features, minimum, |left, right, score| {
            let (Some(left_doc), Some(right_doc)) = (documents.get(left), documents.get(right))
            else {
                return;
            };
            let left_names = [left_doc.id, left_doc.action_id().unwrap_or(left_doc.id)];
            let right_names = [right_doc.id, right_doc.action_id().unwrap_or(right_doc.id)];
            if left_doc.id == right_doc.id
                || is_distinct_pair(
                    &left_doc.payload,
                    &left_doc.payload,
                    &left_names,
                    &right_doc.payload,
                    &right_doc.payload,
                    &right_names,
                    &config.distinct_from,
                )
            {
                return;
            }
            for (weak, strong) in [(left, right), (right, left)] {
                let (Some(weak_gates), Some(strong_gates), Some(weak), Some(strong)) = (
                    gates.get(weak),
                    gates.get(strong),
                    documents.get(weak),
                    documents.get(strong),
                ) else {
                    continue;
                };
                let missing: Vec<_> = strong_gates
                    .keys()
                    .filter(|gate| !weak_gates.contains_key(*gate))
                    .cloned()
                    .collect();
                if missing.is_empty() {
                    continue;
                }
                diagnostics.push(finding(
                    weak.id,
                    "NORN-HYGIENE-MISSING-GUARD",
                    DiagnosticSeverity::Error,
                    Span::pointer("/payload"),
                    format!(
                        "Action `{}` overlaps `{}` on {:.0}% of mutation fields on `{target}` \
                         and omits {}",
                        weak.action_id().unwrap_or(weak.id),
                        strong.action_id().unwrap_or(strong.id),
                        score * 100.0,
                        missing.join(", ")
                    ),
                ));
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

/// A tree edit removes at most one matching feature per cost unit. Use a
/// weaker Jaccard bound so the inverted index retains every possible TSED match.
fn branches(bundle: &Bundle<'_>, minimum: f64, diagnostics: &mut Vec<Diagnostic>) {
    let mut groups = BTreeMap::<&str, Vec<Branch<'_>>>::new();
    for document in &bundle.documents {
        if document.kind != ArtifactKind::Rule {
            continue;
        }
        let payload = &document.payload;
        let group = if document.flow() { "flow" } else { "decision" };
        for (node, content, row_index, row) in table_rows(payload) {
            let id = string(row, "_id").filter(|id| !id.is_empty());
            if group == "flow" && id == Some("otherwise") {
                continue;
            }
            let mut slots = BTreeMap::new();
            for role in ["inputs", "outputs"] {
                for (column_index, column) in items(content, role).iter().enumerate() {
                    let Some(cell) = string(column, "id").and_then(|id| get(row, id)) else {
                        continue;
                    };
                    let key = string(column, "field").map_or_else(
                        || format!("{role}:{column_index}"),
                        |field| format!("{role}:{field}"),
                    );
                    let tree = cell
                        .as_string()
                        .map_or_else(|| Tree::json(cell), Tree::expression);
                    slots.insert((key, column_index), tree);
                }
            }
            if slots.is_empty() {
                continue;
            }
            groups.entry(group).or_default().push(Branch {
                document,
                path: format!("/payload/graph/nodes/{node}/content/rules/{row_index}"),
                name: id.map_or_else(|| row_index.to_string(), str::to_owned),
                tree: Tree::new(
                    group,
                    slots
                        .into_iter()
                        .map(|((key, _), tree)| tree.slot(&key))
                        .collect(),
                ),
            });
        }
        if let Some(decision) = get(payload, "decision") {
            for (index, row) in items(decision, "rows").iter().enumerate() {
                let children = members(row)
                    .filter(|(key, _)| matches!(*key, "when" | "output"))
                    .map(|(key, value)| Tree::json(value).slot(key))
                    .collect();
                groups.entry("decision").or_default().push(Branch {
                    document,
                    path: format!("/payload/decision/rows/{index}"),
                    name: string(row, "rowId").map_or_else(|| index.to_string(), str::to_owned),
                    tree: Tree::new("decision", children),
                });
            }
        }
        for (index, step) in items(payload, "steps")
            .iter()
            .enumerate()
            .filter(|_| document.flow())
        {
            let children = members(step)
                .filter(|(key, _)| !matches!(*key, "id" | "name" | "description" | "title"))
                .map(|(key, value)| Tree::json(value).slot(key))
                .collect();
            groups.entry("flow").or_default().push(Branch {
                document,
                path: format!("/payload/steps/{index}"),
                name: string(step, "id").map_or_else(|| index.to_string(), str::to_owned),
                tree: Tree::new("flow", children),
            });
        }
    }
    for group in groups.into_values().filter(|group| group.len() > 1) {
        report_branch_group(&group, minimum, diagnostics);
    }
}

fn report_branch_group(group: &[Branch<'_>], minimum: f64, diagnostics: &mut Vec<Diagnostic>) {
    let features: Vec<_> = group.iter().map(|branch| branch.tree.features()).collect();
    let lower_bound = (minimum / (2.0 - minimum)).next_down().max(0.0);
    candidates(&features, lower_bound, |left, right, _| {
        let (Some(left), Some(right)) = (group.get(left), group.get(right)) else {
            return;
        };
        let size = left.tree.size.max(right.tree.size);
        let distance = left.tree.distance(&right.tree);
        let score = numeric_size(size.saturating_sub(distance)) / numeric_size(size);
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

fn numeric_size(size: usize) -> f64 {
    f64::from(u32::try_from(size).unwrap_or(u32::MAX))
}

#[cfg(test)] #[rustfmt::skip] mod tests {
    use crate::hygiene::{BundleMode, HygieneConfig, analyze_ontology_hygiene};
    use serde_json::{Value, json};
    fn env(id: &str, kind: &str, payload: &Value) -> Result<norn_ir::ArtifactEnvelope, serde_json::Error> { serde_json::from_value(json!({"irVersion":"0.1","artifactId":id,"kind":kind,"namespace":"acme","name":id,"version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":payload})) }
    #[test]
    fn v2_actions_similarity_waivers_and_usage() -> Result<(), Box<dyn std::error::Error>> {
        let mk = |id: &str, pres: Value, waiver: Option<Value>| {
            let mut ext = json!({"norn.v2/1.0.0":{"action":{"contract":{"actionId":id,"actionVersion":"2","bindings":[{"mode":"pin","name":"r","objectType":"acme.Refund"}]},"writes":[{"binding":"r","objectType":"acme.Refund","property":"amount"},{"binding":"r","objectType":"acme.Refund","property":"approved"}],"preconditions":pres}}});
            if let Some(w) = waiver { ext["norn.structural/1"] = json!({"distinctFrom": w}); }
            env(id, "action", &json!({"actionId":id,"scopeRequired":["orgId","environmentId"],"idempotent":false,"ledgered":true,"inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"writes":[{"entityKind":"acme.Refund","change":"modified"}],"extensions":ext}))
        };
        let guard = json!([{"refusal":"acme.limit","rule":{"ruleId":"g","body":"(amount > 100)"}}]);
        for (waiver, want) in [(None, 1), (Some(json!([{"target":"acme.approve","reason":"emergency path"}])), 0), (Some(json!([{"target":"acme.approve","reason":"   "}])), 1)] {
            let r = analyze_ontology_hygiene(&[mk("acme.approve", guard.clone(), None)?, mk("acme.urgent", json!([]), waiver)?], &HygieneConfig::default());
            assert_eq!(r.diagnostics.iter().filter(|d| d.code.as_str() == "NORN-HYGIENE-MISSING-GUARD").count(), want, "{r:?}");
        }
        let docs = [
            env("acme.Ord.entity", "entity", &json!({"entityVersion":"2.0","objectType":{"name":"acme.Ord","properties":[{"id":"total","type":{"kind":"integer"}},{"id":"unused","type":{"kind":"integer"}},{"id":"approved","type":{"kind":"boolean"},"default":false}],"links":[{"id":"lines","target":"acme.Line","cardinality":{"to":"many","from":"one","required":false}}],"invariants":[{"id":"inv","classification":"integrity","message":"Approval required","rule":{"ruleId":"inv","ruleVersion":"3","output":{"kind":"bool"},"params":{},"program":{"params":[],"body":{"result":0,"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"self","property":"approved"}}}]}}}}]},"extensions":{"norn.v2/1.0.0":{"object":{"name":"acme.Ord"},"views":[{"viewId":"acme.v","from":"acme.Ord","groupBy":[],"defaultLimit":10,"maxLimit":100,"select":[{"name":"t","ty":{"kind":"int","lo":0,"hi":10},"value":{"kind":"field","path":{"property":"total"}}}]}]}}}))?,
            env("acme.Line.entity", "entity", &json!({"entityVersion":"2.0","objectType":{"name":"acme.Line","properties":[{"id":"qty","type":{"kind":"integer"}}]},"extensions":{"norn.v2/1.0.0":{"object":{"name":"acme.Line"},"laws":[{"ruleId":"l","slice":[{"key":"triggerObject","name":"l","objectType":"acme.Line"}],"program":{"params":[],"body":{"result":0,"lets":[{"id":0,"op":{"kind":"read","path":{"alias":"l","property":"qty"}},"ty":{"kind":"int","lo":0,"hi":10}}]}}}]}}}))?,
            env("acme.create.action", "action", &json!({"actionId":"acme.create","scopeRequired":["orgId","environmentId"],"idempotent":false,"ledgered":true,"inputSchema":{"type":"object","properties":{"input":{"type":"object","properties":{"rows":{"type":"array","items":{"type":"object","properties":{"qty":{"type":"integer"}}}}}}}},"outputSchema":{"type":"object"},"writes":[{"entityKind":"acme.Ord","change":"created"}],"extensions":{"norn.v2/1.0.0":{"action":{"contract":{"actionId":"acme.create","actionVersion":"2","bindings":[{"mode":"produce","name":"o","objectType":"acme.Ord"}]},"writes":[{"binding":"o","objectType":"acme.Ord","property":"total"},{"binding":"o","objectType":"acme.Ord","property":"unused"}],"ownedRows":[{"binding":"o","collection":"lines","childType":"acme.Line","input":"rows"}]}}}}))?,
            env("acme.pol.policy", "policy", &json!({"accessVersion":"0.1","policyId":"acme.pol","rules":[{"ruleId":"c","actions":["acme.create"],"resourceType":"acme.Ord","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["op"]}}]}]}))?,
        ];
        let r = analyze_ontology_hygiene(&docs, &HygieneConfig { bundle_mode: BundleMode::AssembledCell, ..HygieneConfig::default() });
        let dp: Vec<&str> = r.diagnostics.iter().filter(|d| d.code.as_str() == "NORN-HYGIENE-DEAD-PROPERTY").map(|d| d.message.as_str()).collect();
        assert!(dp.iter().any(|m| m.contains("acme.Ord.unused")) && !dp.iter().any(|m| m.contains("acme.Ord.total") || m.contains("acme.Ord.approved") || m.contains("acme.Line.qty")) && !r.diagnostics.iter().any(|d| matches!(d.code.as_str(), "NORN-HYGIENE-DEAD-OBJECT" | "NORN-HYGIENE-DEAD-LINK")), "{r:?}");
        Ok(())
    }
}
