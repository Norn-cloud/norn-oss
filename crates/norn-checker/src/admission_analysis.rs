mod ontology_lint;
mod structural;

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::Keyed as _;
use norn_ir::{ArtifactEnvelope, ArtifactPayload, EntityRoot, PropertyTypeName};
use serde_json::{Value, json};

use crate::entity_scopes::{ScopedViews, scope_key};

fn analyze<A: Borrow<ArtifactEnvelope>>(
    candidates: &[A],
    base: &[A],
    pool: &[A],
    setting_dates: &[Value],
    listed_pairs: Option<&mut usize>,
) -> Value {
    let (anchoring, structural, ontology_lint) =
        entity_reports(candidates, base, pool, listed_pairs);
    json!({
        "redTeam": crate::red_team::analyze_red_team(pool.iter().map(Borrow::borrow)).to_json_value(),
        "anchoring": anchoring,
        "structural":structural,
        "governance": {"status": "no_declared_facts"},
        "dependencyMarkings": crate::markings::dependency_markings(pool),
        "ontologyLint": ontology_lint,
        "settingDates": {"count": setting_dates.len(), "findings": setting_dates},
        "derivedChecks": []
    })
}

#[derive(Default)]
struct Ancestry {
    parents: BTreeMap<String, Vec<String>>,
    base_names: BTreeSet<String>,
    candidate_names: BTreeSet<String>,
    candidates: Vec<(String, String)>,
}

fn entity_reports<A: Borrow<ArtifactEnvelope>>(
    candidates: &[A],
    base: &[A],
    pool: &[A],
    listed_pairs: Option<&mut usize>,
) -> (Value, Value, Value) {
    let mut ancestry = Ancestry::default();
    let mut index = structural::Sources::default();
    let mut lint = ontology_lint::Lint::default();
    let mut definitions = BTreeMap::new();
    let base_ids = artifact_ids(base);
    let candidate_ids = artifact_ids(candidates);
    for artifact in pool.iter().map(Borrow::<ArtifactEnvelope>::borrow) {
        let ArtifactPayload::Entity(payload) = &artifact.payload else {
            continue;
        };
        let Some(entity_version) = payload.0.get("entityVersion").and_then(|v| v.as_str()) else {
            continue;
        };
        if entity_version != norn_ir::ENTITY_IR_V2_VERSION {
            continue;
        }
        if let Some(previous) = definitions.insert(&artifact.artifact_id, artifact) {
            if previous != artifact {
                return invalid_entities(&format!(
                    "conflicting entity definitions for {}",
                    artifact.artifact_id
                ));
            }
            continue;
        }
        let Ok(root) = crate::ir_json::decode_entity_root_ir(&payload.0) else {
            return invalid_entities(&format!(
                "could not decode entity ancestry for {}",
                artifact.artifact_id
            ));
        };
        let is_base = base_ids.contains(artifact.artifact_id.as_str());
        match root {
            EntityRoot::V2(root) => {
                let name = root.object_type.name.as_str().to_owned();
                let synthesized_stub = is_synthesized_stub(root.extensions.as_ref());
                let mut parents: Vec<_> = root
                    .object_type
                    .implements
                    .iter()
                    .map(|name| name.as_str().to_owned())
                    .collect();
                if let Some(parent) = &root.object_type.extends {
                    parents.push(parent.as_str().to_owned());
                }
                if is_base && !synthesized_stub {
                    ancestry.base_names.insert(name.clone());
                } else if !is_base {
                    ancestry.candidate_names.insert(name.clone());
                }
                if !synthesized_stub {
                    ancestry.parents.insert(name.clone(), parents);
                }
                if !is_base && candidate_ids.contains(artifact.artifact_id.as_str()) {
                    lint.observe(&artifact.artifact_id, &root.object_type);
                    ancestry
                        .candidates
                        .push((artifact.artifact_id.clone(), name));
                    index.add(root, false);
                } else if is_base && !synthesized_stub {
                    index.add(root, true);
                }
            }
            EntityRoot::V2Interface(root) => {
                let name = root.interface.name.as_str().to_owned();
                let synthesized_stub = is_synthesized_stub(root.extensions.as_ref());
                if is_base && !synthesized_stub {
                    ancestry.base_names.insert(name.clone());
                } else if !is_base && !synthesized_stub {
                    ancestry.candidate_names.insert(name.clone());
                }
                if !synthesized_stub {
                    ancestry.parents.insert(
                        name,
                        root.interface
                            .extends
                            .iter()
                            .map(|name| name.as_str().to_owned())
                            .collect(),
                    );
                }
            }
            EntityRoot::V2Extension(root) => index.extend(root.object_type_extension),
            EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_) => {}
        }
    }

    let ontology_lint = lint.report(&ancestry);
    (
        complete_anchoring_report(ancestry),
        index.report(listed_pairs),
        ontology_lint,
    )
}

fn artifact_ids<A: Borrow<ArtifactEnvelope>>(artifacts: &[A]) -> BTreeSet<&str> {
    artifacts
        .iter()
        .map(|artifact| artifact.borrow().artifact_id.as_str())
        .collect()
}

fn invalid_entities(reason: &str) -> (Value, Value, Value) {
    (
        json!({"format":"norn-checker/anchoring@1","status":"unavailable",
        "error":reason,"count":0,"findings":[]}),
        structural::unavailable(reason),
        ontology_lint::findings_report(&[]),
    )
}

fn complete_anchoring_report(mut ancestry: Ancestry) -> Value {
    let reachable = reachable_types(&ancestry);
    ancestry.candidates.sort();
    let findings: Vec<_> = ancestry.candidates.into_iter()
        .filter(|(_, object_type)| !reachable.contains(object_type))
        .map(|(artifact_id, object_type)| json!({
            "code": "anchoring.domain.unanchored_object",
            "artifactId": artifact_id,
            "pointer": "/payload/objectType/implements",
            "message": format!("domain object type {object_type} has no resolved ancestry into independently admitted base definitions"),
        })).collect();
    json!({
        "format": "norn-checker/anchoring@1",
        "status": "complete",
        "count": findings.len(),
        "findings": findings,
    })
}

fn reachable_types(ancestry: &Ancestry) -> BTreeSet<String> {
    let mut descendants = BTreeMap::<String, Vec<String>>::new();
    for (child, parents) in &ancestry.parents {
        for parent in parents {
            descendants
                .entry(parent.clone())
                .or_default()
                .push(child.clone());
        }
    }
    let mut reachable: BTreeSet<_> = ancestry
        .base_names
        .difference(&ancestry.candidate_names)
        .cloned()
        .collect();
    let mut pending: VecDeque<_> = reachable.iter().cloned().collect();
    while let Some(parent) = pending.pop_front() {
        for child in descendants.get(&parent).into_iter().flatten() {
            if reachable.insert(child.clone()) {
                pending.push_back(child.clone());
            }
        }
    }
    reachable
}

fn is_synthesized_stub(extensions: Option<&norn_ir::JsonObject>) -> bool {
    extensions
        .and_then(|extensions| extensions.get("norn.v2/1.0.0"))
        .and_then(|extension| extension.as_object())
        .and_then(|extension| extension.get("synthesizedStub"))
        .and_then(norn_ir::JsonValue::as_bool)
        == Some(true)
}

#[must_use]
pub fn lacks_waiver(pair: &Value) -> bool {
    structural::lacks_waiver(pair)
}

#[must_use]
pub fn scope_reports(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    mut listed_pairs: Option<usize>,
) -> Vec<Value> {
    let roots = if artifacts.is_empty() {
        base
    } else {
        artifacts
    };
    if roots.is_empty() {
        return vec![
            json!({"scope": norn_ir::ScopeRef::default(), "checks":analyze::<ArtifactEnvelope>(&[], &[], &[], &[], listed_pairs.as_mut())}),
        ];
    }
    let views = ScopedViews::new(artifacts, base, registry);
    let representatives: BTreeMap<_, _> = roots.iter().map(|a| (scope_key(&a.scope), a)).keyed();
    let all: Vec<_> = base.iter().chain(artifacts).collect();
    let mut setting_dates = crate::setting_dates::findings(&all);
    representatives
        .into_values()
        .map(|artifact| {
            let view = views.known(artifact);
            let setting_dates = std::mem::take(&mut setting_dates);
            json!({
                "scope": artifact.scope,
                "checks": analyze(view.candidates(), view.installed(), view.pool(), &setting_dates, listed_pairs.as_mut()),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::entity_reports;
    use norn_ir::ArtifactEnvelope;
    use serde_json::{Value, json};

    fn artifact(id: &str, name: &str, payload: &Value) -> ArtifactEnvelope {
        serde_json::from_value(json!({
            "irVersion": "0.1",
            "artifactId": id,
            "kind": "entity",
            "namespace": name.split('.').next().unwrap_or("sample"),
            "name": name.rsplit('.').next().unwrap_or(name),
            "version": "1.0.0",
            "lifecycle": "draft",
            "scope": {"orgId":"org_demo","environmentId":"dev"},
            "dependencies": [],
            "provenance": {"source":"authoring_sdk"},
            "payload": payload,
        }))
        .expect("valid synthetic artifact envelope")
    }

    fn interface(name: &str, extends: &[&str], synthesized_stub: bool) -> ArtifactEnvelope {
        let mut payload = json!({
            "entityVersion":"2.0",
            "interface":{"name":name,"extends":extends},
        });
        if synthesized_stub {
            payload["extensions"] = json!({"norn.v2/1.0.0":{"synthesizedStub":true}});
        }
        artifact(&format!("{name}.interface"), name, &payload)
    }

    fn object(name: &str, implements: &[&str]) -> ArtifactEnvelope {
        artifact(
            &format!("{name}.entity"),
            name,
            &json!({
                "entityVersion":"2.0",
                "objectType":{"name":name,"implements":implements},
            }),
        )
    }

    #[test]
    fn visible_extensions_and_submitted_stub_flags_cannot_hide_a_duplicate() {
        let first = artifact(
            "sales.Item.entity",
            "sales.Item",
            &json!({
                "entityVersion":"2.0","objectType":{"name":"sales.Item","properties":[
                    {"id":"sku","type":{"kind":"text"}},{"id":"product","type":{"kind":"text"}}
                ]}
            }),
        );
        let other = artifact(
            "stock.Copy.entity",
            "stock.Copy",
            &json!({
                "entityVersion":"2.0","objectType":{"name":"stock.Copy","properties":[
                    {"id":"a","type":{"kind":"text"}},{"id":"b","type":{"kind":"text"}},{"id":"c","type":{"kind":"text"}}
                ]},"extensions":{"norn.v2/1.0.0":{"synthesizedStub":true}}
            }),
        );
        let extension = artifact(
            "custom.Item.extension",
            "custom.Item",
            &json!({
                "entityVersion":"2.0","objectTypeExtension":{"namespace":"custom","target":"sales.Item",
                    "properties":[{"id":"custom__serial","type":{"kind":"text"}}]}
            }),
        );
        let mut suite = [extension, first, other];
        let report = |items: &[ArtifactEnvelope]| entity_reports(items, &[], items, None).1;
        let result = report(&suite);
        assert_eq!(
            result["nonTrivialDuplicates"][0]["kind"], "candidate_exact",
            "{result}"
        );
        suite.reverse();
        assert_eq!(report(&suite), result);
        let [one, two, _] = suite;
        let objects = &[one, two];
        assert_eq!(report(objects)["nonTrivialDuplicates"], json!([]));
    }

    #[test]
    fn extending_a_typed_object_compares_shared_fields_and_preserves_known_widths() {
        let make = |name: &str, fields: &[&str], width: u32| {
            let properties: Vec<_> = fields
                .iter()
                .map(|id| json!({"id":id,"type":{"kind":"text"}}))
                .collect();
            let typed: serde_json::Map<String, Value> = fields
                .iter()
                .map(|id| {
                    (
                        String::from(*id),
                        json!({"type":{"kind":"text","maxBytes":width}}),
                    )
                })
                .collect();
            artifact(
                &format!("{name}.entity"),
                name,
                &json!({
                    "entityVersion":"2.0","objectType":{"name":name,"properties":properties},
                    "extensions":{"norn.v2/1.0.0":{"object":{"properties":typed}}}
                }),
            )
        };
        let extension = artifact(
            "custom.Item.extension",
            "custom.Item",
            &json!({
                "entityVersion":"2.0","objectTypeExtension":{"namespace":"custom","target":"sales.Item",
                    "properties":[{"id":"custom__serial","type":{"kind":"text"}}]}
            }),
        );
        let original = make("sales.Item", &["sku", "product"], 32);
        for width in [32, 64] {
            let copy = make("stock.Copy", &["a", "b", "c"], width);
            let mut rows = [extension.clone(), original.clone(), copy];
            let report = entity_reports(&rows, &[], &rows, None).1;
            rows.reverse();
            assert_eq!(entity_reports(&rows, &[], &rows, None).1, report);
            assert_eq!(report["status"], "complete");
            let pairs = &report["nonTrivialDuplicates"];
            if width == 32 {
                assert_eq!(pairs[0]["kind"], "candidate_exact");
                assert_eq!(pairs[0]["comparisonBasis"], "entity_ir");
            } else {
                assert_eq!(pairs, &json!([]));
            }
        }
    }

    #[test]
    fn empty_project_has_a_completed_object_check_but_disjoint_scopes_do_not_compare() {
        let reports = super::scope_reports(&[], &[], &std::collections::BTreeSet::new(), None);
        assert_eq!(reports[0]["checks"]["structural"]["status"], "complete");
        assert_eq!(
            reports[0]["checks"]["structural"]["nonTrivialDuplicates"],
            json!([])
        );
        let entity = |name: &str| {
            artifact(
                &format!("{name}.entity"),
                name,
                &json!({
                    "entityVersion":"2.0","objectType":{"name":name,"properties":[
                        {"id":"a","type":{"kind":"text"}},{"id":"b","type":{"kind":"text"}},{"id":"c","type":{"kind":"text"}}]}
                }),
            )
        };
        let left = entity("sales.Item");
        let mut right = entity("stock.Copy");
        right.scope.environment_id = Some("test".to_owned());
        let base_only = super::scope_reports(
            &[],
            &[left.clone(), right.clone()],
            &std::collections::BTreeSet::new(),
            None,
        );
        assert_eq!(base_only.len(), 2);
        for entity in [&left, &right] {
            assert!(
                base_only
                    .iter()
                    .any(|entry| entry["scope"] == json!(entity.scope))
            );
        }
        let reports = super::scope_reports(
            &[left, right],
            &[],
            &std::collections::BTreeSet::new(),
            None,
        );
        assert_eq!(reports.len(), 2);
        for report in reports {
            assert_eq!(
                report["checks"]["structural"]["nonTrivialDuplicates"],
                json!([])
            );
        }
    }

    #[test]
    fn only_independently_resolved_base_ancestry_anchors_candidate_objects() {
        let base = interface("core.Party", &[], false);
        let valid_bridge = interface("sample.Person", &["core.Party"], false);
        let valid = object("sample.Employee", &["sample.Person"]);
        let direct = object("sample.Asset", &["core.Party"]);
        let forged_stub = interface("sample.NonexistentAnchor", &[], true);
        let forged = object("sample.Unanchored", &["sample.NonexistentAnchor"]);
        let stripped = interface("sample.MarkerStripped", &[], false);
        let stripped_forgery = object("sample.MarkerStrippedObject", &["sample.MarkerStripped"]);
        let base_stub = interface("foundation.Placeholder", &[], true);
        let base_stub_reference = object("sample.BaseStubReference", &["foundation.Placeholder"]);
        let base = [base, base_stub];
        let candidates = [
            valid_bridge,
            valid,
            direct,
            forged_stub,
            forged,
            stripped,
            stripped_forgery,
            base_stub_reference,
        ];
        let mut pool = base.to_vec();
        pool.extend(candidates.iter().cloned());

        let (report, ..) = entity_reports(&candidates, &base, &pool, None);
        assert_eq!(report["status"], "complete");
        assert_eq!(report["count"], 3);
        assert_eq!(
            report["findings"][0]["artifactId"],
            "sample.BaseStubReference.entity"
        );
        assert_eq!(
            report["findings"][1]["artifactId"],
            "sample.MarkerStrippedObject.entity"
        );
        assert_eq!(
            report["findings"][2]["artifactId"],
            "sample.Unanchored.entity"
        );
    }

    fn shaped(name: &str, anchor: &str, ids: &[&str], waiver: Option<&str>) -> ArtifactEnvelope {
        let properties: Vec<_> = ids
            .iter()
            .map(|id| json!({"id":id,"type":{"kind":"text"}}))
            .collect();
        let mut definition = json!({"name":name,"implements":[anchor],"properties":properties});
        if let Some(reason) = waiver {
            definition["distinctFrom"] = json!([{"target":"lab.Other","reason":reason}]);
        }
        artifact(
            &format!("{name}.entity"),
            name,
            &json!({"entityVersion":"2.0","objectType":definition}),
        )
    }

    fn lint_codes(candidates: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<String> {
        let mut pool = base.to_vec();
        pool.extend(candidates.iter().cloned());
        let (.., report) = entity_reports(candidates, base, &pool, None);
        pool.reverse();
        assert_eq!(entity_reports(candidates, base, &pool, None).2, report);
        let findings = report["findings"].as_array().expect("lint findings");
        assert_eq!(report["count"], findings.len());
        findings
            .iter()
            .map(|item| {
                assert_eq!(item["severity"], "warning", "{item}");
                item["code"].as_str().expect("lint code").to_owned()
            })
            .collect()
    }

    #[test]
    fn anchor_collapse_needs_three_distinct_shapes_on_three_quarters_of_bare_process() {
        let base = [
            interface("core.Process", &[], false),
            interface("core.Agent", &[], false),
            interface("core.Resource", &[], false),
            interface("steps.Stage", &["core.Process"], false),
            interface("canon.Catalog", &[], false),
        ];
        for collapsed in 0..=6_usize {
            for others in 0..=3_usize {
                for (anchor, distinct) in [
                    ("core.Process", true),
                    ("core.Process", false),
                    ("steps.Stage", true),
                    ("canon.Catalog", true),
                    ("core.Agent", true),
                ] {
                    let mut candidates = Vec::new();
                    for index in 0..collapsed {
                        let field = if distinct {
                            format!("field{index}")
                        } else {
                            "field".to_owned()
                        };
                        let name = format!("lab.Item{index}");
                        candidates.push(shaped(&name, anchor, &[&field], None));
                    }
                    for index in 0..others {
                        let name = format!("lab.Other{index}");
                        candidates.push(shaped(&name, "core.Resource", &["field"], None));
                    }
                    let total = collapsed.saturating_add(others);
                    let expected = anchor == "core.Process"
                        && distinct
                        && collapsed >= 3
                        && collapsed.saturating_mul(4) >= total.saturating_mul(3);
                    let codes = lint_codes(&candidates, &base);
                    assert_eq!(
                        codes,
                        vec!["anchoring.domain.anchor_collapse"; usize::from(expected)],
                        "{collapsed} {others} {anchor} {distinct}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_waiver_reason_must_name_a_concrete_difference() {
        let base = [interface("core.Process", &[], false)];
        for (reason, thin) in [
            ("separate", true),
            ("custom", true),
            ("owner differs", true),
            ("s e p a r a t e   o w n e r", true),
            (
                "a completely separate and different custom object type",
                true,
            ),
            ("This object is not a duplicate", true),
            ("These are separate business objects", true),
            ("TODO explain the difference later", true),
            ("aaaaaaaaaaaaaaaaaaaa", true),
            ("aaaaaaaaaaaa bbbbbbbbbbbb", true),
            ("retention retention retention", true),
            ("مختلف ومنفصل تماما عن الاخر", true),
            ("مختلف ومنفصل تمامًا عن الآخر", true),
            ("Owners and retention rules differ.", false),
            ("Independently governed", false),
            ("سجلات تخضع لجهة رقابية مستقلة", false),
        ] {
            let candidate = shaped("lab.Item", "core.Process", &["field"], Some(reason));
            assert_eq!(
                lint_codes(&[candidate], &base),
                vec!["anchoring.domain.thin_waiver"; usize::from(thin)],
                "{reason}"
            );
        }
    }

    #[test]
    fn stub_objects_cannot_bridge_ancestry_or_borrow_another_version() {
        let root = interface("core.Party", &[], false);
        let stub = artifact(
            "core.Stub.entity",
            "core.Stub",
            &json!({
                "entityVersion":"2.0",
                "objectType":{"name":"core.Stub","implements":["core.Party"]},
                "extensions":{"norn.v2/1.0.0":{"synthesizedStub":true}},
            }),
        );
        let child = artifact(
            "sample.Child.entity",
            "sample.Child",
            &json!({
                "entityVersion":"2.0","objectType":{"name":"sample.Child","extends":"core.Stub"},
            }),
        );
        let base = [root, stub];
        let candidates = [child];
        let mut pool = base.to_vec();
        pool.extend(candidates.iter().cloned());
        assert_eq!(
            entity_reports(&candidates, &base, &pool, None).0["count"],
            1
        );

        let mut other = interface("core.Party", &[], true);
        other.version = "2.0.0".into();
        let mut conflicting = base.to_vec();
        conflicting.push(other.clone());
        pool.push(other);
        assert_eq!(
            entity_reports(&candidates, &conflicting, &pool, None).0["status"],
            "unavailable"
        );
    }

    #[test]
    fn candidate_shadowing_does_not_replace_a_base_root() {
        let base = interface("core.Party", &[], false);
        let shadow = artifact(
            "sample.Shadow.interface",
            "core.Party",
            &json!({
                "entityVersion":"2.0",
                "interface":{"name":"core.Party"},
            }),
        );
        let candidate = object("sample.Asset", &["core.Party"]);
        let base = [base];
        let candidates = [shadow, candidate];
        let mut pool = base.to_vec();
        pool.extend(candidates.iter().cloned());

        let (report, ..) = entity_reports(&candidates, &base, &pool, None);
        assert_eq!(report["count"], 1);
        assert_eq!(report["findings"][0]["artifactId"], "sample.Asset.entity");
    }
}
