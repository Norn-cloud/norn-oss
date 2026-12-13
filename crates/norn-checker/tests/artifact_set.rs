#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

//! The artifact-set resolver and the T3 entry point that
//! runs the per-kind set checks over the resolved set.
//!
//! The cases are data: `fixtures/ir/artifact-set/*.case.json` each name an
//! installed base, an optional tenant layer, and candidate artifacts (a
//! fixture path under `fixtures/`, optionally with top-level envelope members
//! replaced by `patch`), and list the exact `(artifactId, code, pointer)`
//! findings of [`check_artifact_set`]. Every resolution code has at least one
//! negative case, and valid sets have an empty expectation.

use crate::core_preservation_fixtures::read_json;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use norn_checker::{EntityArtifactSetContext, TenantLayer, check_artifact_set};
use norn_ir::{ArtifactEnvelope, ExtensionNamespace, PropertyTypeName, ScopeRef};
use serde_json::{Value, json};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

/// A case artifact: a fixture path, or `{fixture, patch}`.
fn artifact(entry: &Value) -> ArtifactEnvelope {
    let path = entry
        .as_str()
        .or_else(|| entry.get("fixture")?.as_str())
        .expect("fixture path");
    let mut value = read_json(&fixtures().join(path));
    if let Some(Value::Object(patch)) = entry.get("patch") {
        for (key, member) in patch {
            value[key] = member.clone();
        }
    }
    serde_json::from_value(value).expect("envelope should decode")
}

fn artifacts(case: &Value, key: &str) -> Vec<ArtifactEnvelope> {
    case.get(key)
        .and_then(Value::as_array)
        .map_or_default(|entries| entries.iter().map(artifact).collect())
}

fn located(f: norn_checker::Diagnostic) -> Vec<String> {
    let (id, code) = (f.artifact_id.unwrap_or_default(), f.code.as_str().to_owned());
    vec![id, code, f.span.map_or_default(|span| span.pointer)]
}

/// `(artifactId, code, pointer)` of every [`check_artifact_set`] finding.
fn run(case: &Value) -> Vec<Vec<String>> {
    diagnostics(case).into_iter().map(located).collect()
}

fn diagnostics(case: &Value) -> Vec<norn_checker::Diagnostic> {
    let (base, candidates) = (artifacts(case, "base"), artifacts(case, "artifacts"));
    let registry: BTreeSet<PropertyTypeName> = case
        .get("registry")
        .map_or_default(|names| serde_json::from_value(names.clone()).expect("registry names"));
    let tenant = case.get("tenant").map(|tenant| {
        (
            tenant["tenantId"].as_str().expect("tenantId").to_owned(),
            ExtensionNamespace(tenant["namespace"].as_str().expect("namespace").to_owned()),
        )
    });
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &base,
        tenant: tenant.as_ref().map(|(tenant_id, namespace)| TenantLayer {
            tenant_id,
            namespace,
        }),
    };
    check_artifact_set(&candidates, &context)
}

#[test]
fn every_case_reports_exactly_its_expected_findings() {
    let paths: BTreeSet<_> = fs::read_dir(fixtures().join("ir/artifact-set"))
        .expect("case directory")
        .map(|entry| entry.expect("directory entry").path())
        .filter(|path| path.to_string_lossy().ends_with(".case.json"))
        .collect();
    assert!(paths.len() >= 12, "expected the artifact-set case fixtures");
    for path in paths {
        let case = read_json(&path);
        let expected: Vec<Vec<String>> =
            serde_json::from_value(case["expect"].clone()).expect("expect is a list of triples");
        assert_eq!(run(&case), expected, "{path:?}");
    }
}

#[test]
fn a_narrower_scope_sees_a_broader_one_but_not_the_reverse() {
    let registry = ScopeRef {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
        ..ScopeRef::default()
    };
    let [mut tenant, mut other, mut other_org] = [(); 3].map(|()| registry.clone());
    tenant.tenant_id = Some("tenant_acme".into());
    other.tenant_id = Some("tenant_beta".into());
    other_org.org_id = Some("org_other".into());
    for (reader, target, expected) in [
        (&tenant, &registry, None),
        (&registry, &registry, None),
        (&registry, &tenant, Some(("tenantId", "tenant_acme", None))),
        (&other, &tenant, Some(("tenantId", "tenant_acme", Some("tenant_beta")))),
        (&tenant, &other_org, Some(("orgId", "org_other", Some("org_demo")))),
    ] {
        assert_eq!(norn_checker::scope_conflict(reader, target), expected);
    }
    assert!(norn_checker::scope_conflict(&ScopeRef::default(), &registry).is_some());
}

fn instance_case(cycle: bool, suffix: &str) -> Value {
    let mut case = read_json(&fixtures().join("ir/artifact-set/valid-retail-set.case.json"));
    let original = read_json(&fixtures().join("ir/retail-core.business_pack.json"));
    let mut leaf = original["payload"].clone();
    leaf["packId"] = json!("retail.pack.leaf");
    let entry = json!({"fixture":"ir/retail-core.business_pack.json",
        "patch":{"artifactId":"retail.pack.leaf", "payload":leaf}});
    let pin = norn_checker::receipt::ArtifactRef::of(&artifact(&entry)).expect("pin");
    let pin = json!({"artifactId":pin.artifact_id,"version":pin.version,"sha256":pin.sha256});
    let a = json!({"instanceId":format!("a:{suffix}"), "pack":pin});
    let b = json!({"instanceId":format!("b:e\u{301}:{suffix}"), "pack":pin});
    let declarations = json!([
        {"instanceId":a["instanceId"],"scope":original["scope"],"pack":pin,"imports":{},"instances":[b]},
        {"instanceId":format!("b:é:{suffix}"),"scope":original["scope"],"pack":pin,
         "imports":if cycle {json!({"back":a})} else {json!({})},"instances":[]}
    ]);
    let entries = case["artifacts"].as_array_mut().expect("artifacts");
    entries[0] = json!({"fixture":"ir/retail-core.business_pack.json","patch":{"payload":original["payload"]}});
    entries[0]["patch"]["payload"]["instances"] = declarations;
    entries.push(entry);
    case
}

proptest::proptest! {
    #[test]
    fn pack_pin_1_generated_graph_cycles_refuse(cycle in proptest::bool::ANY, suffix in "[a-z0-9]{1,12}") {
        let mut case = instance_case(cycle, &suffix);
        let findings = run(&case);
        proptest::prop_assert_eq!(findings.iter().any(|finding| finding[1] == "core.composition.instance_cycle"), cycle);
        let (set, roots) = (artifacts(&case, "artifacts"), ["retail.pack.core".to_owned()].into());
        let sealed = norn_checker::artifact_set::protected_closure(&set, &roots);
        proptest::prop_assert_eq!(sealed.is_err(), cycle);
        if !cycle {
            proptest::prop_assert!(findings.is_empty() && sealed.expect("resolved").iter().any(|a| a.artifact_id == "retail.pack.leaf"));
            let mut stale = case["artifacts"][0]["patch"]["payload"]["instances"][1].clone();
            let mut blank = stale.clone();
            (stale["instanceId"], stale["pack"]["sha256"], blank["scope"]["tenantId"]) = (json!(format!("b:e\u{301}:{suffix}")), json!("a".repeat(64)), json!(" "));
            case["artifacts"][0]["patch"]["payload"]["instances"].as_array_mut().expect("instances").push(stale.clone());
            let dup = run(&case);
            proptest::prop_assert!(dup.iter().any(|f| f[1] == "core.composition.duplicate_instance") && dup.iter().any(|f| f[1] == "core.composition.unresolved_pin" && f[2] == "/payload/instances/0"));
            for bad in [json!({}), json!([{"instanceId":suffix}]), json!([stale]), json!([blank])] {
                case["artifacts"][0]["patch"]["payload"]["instances"] = bad;
                let invalid = artifacts(&case, "artifacts");
                let errors = norn_checker::artifact_set::protected_closure(&invalid, &roots).expect_err("missing or stale pin");
                proptest::prop_assert_eq!(errors, norn_checker::artifact_set::review_pack_bindings(&invalid, &[]).findings);
            }
        }
    }

    #[test]
    fn param_exact_generated_active_set_is_unique(rows in proptest::collection::vec((0i64..100, proptest::option::of(0i64..100), 0u64..10), 0..8), at in 0i64..100, snapshot in 0u64..10) {
        use norn_checker::parameter::{ParameterWindow, ParameterError, unique_active};
        let windows: Vec<_> = rows.iter().map(|&(from, to, revision)| ParameterWindow { from: (from, 0), to: to.map(|x| (x, 0)), revision }).collect();
        let actual = unique_active(&windows, (at, 0), snapshot);
        let active: Vec<_> = rows.iter().enumerate().filter(|(_, (from, to, revision))| *revision <= snapshot && *from <= at && to.is_none_or(|end| at < end)).map(|(i, _)| i).collect();
        let expected = if rows.iter().any(|(from, to, _)| to.is_some_and(|end| end <= *from)) { Err(ParameterError::Invalid) } else { match active.as_slice() { [] => Ok(None), [one] => Ok(Some(*one)), _ => Err(ParameterError::Ambiguous) } };
        proptest::prop_assert_eq!(actual, expected);
    }
}

#[test]
fn reconcile_scoped_instances_before_admission() {
    type Case<'a> = (usize, Option<usize>, &'a str, &'a str);
    let raw = include_str!("fixtures/composition-bindings.json");
    let (contract, cases): (Value, Vec<Case<'_>>) = serde_json::from_str(raw).expect("cases");
    for (count, selected, mismatch, expected) in cases {
        let (mut case, mut effect) = (instance_case(false, "contracts"), contract.clone());
        let entries = case["artifacts"].as_array_mut().expect("artifacts");
        let template = entries.last().expect("leaf").clone();
        let (mut instances, mut proposals) = (Vec::new(), Vec::new());
        let blocked = matches!(mismatch, "downstream" | "dangling");
        let keys = mismatch.split('+').filter(|k| contract.get(*k).is_some());
        effect["authority"] = json!("cafe\u{0301}");
        for key in keys.clone() {
            effect[key] = json!("other");
        }
        let (mut import, mut children) = (json!({}), Vec::new());
        for i in std::iter::once(0).chain((1..=count).rev()) {
            let mut entry = template.clone();
            let id = format!("retail.pack.node{i}");
            let payload = &mut entry["patch"]["payload"];
            (payload["packId"], payload["provides"]) = (json!(id), json!(["p.e\u{0301}"]));
            payload["extensions"] = if mismatch == "version" {
                json!({"norn.bindings/2.0.0":{"requires":{"réserve":contract},"offers":{}}})
            } else if (matches!(mismatch, "legacy" | "dependency" | "empty") && i == 0)
                || (mismatch == "unrelated" && i < 2)
            {
                json!({})
            } else if i == 0 {
                json!({"norn.bindings/1.0.0":{"requires":{"réserve":effect},
                    "offers":if mismatch == "self" {json!({"p.é":contract})} else {json!({})}}})
            } else {
                json!({"norn.bindings/1.0.0":{"requires":{},
                    "offers":if mismatch == "empty" {json!({})} else {json!({"p.é":contract})}}})
            };
            entry["patch"]["artifactId"] = json!(id);
            if i == 0 && matches!(mismatch, "dependency" | "reviewed" | "conflict") {
                let target = if mismatch == "conflict" { "2" } else { "1" };
                entry["patch"]["dependencies"] = json!([{"artifactId":format!("retail.pack.node{target}"), "kind":"business_pack","version":"0.1.0","required":true}]);
            }
            let pack = artifact(&entry);
            let pin = norn_checker::receipt::ArtifactRef::of(&pack).expect("pin");
            if i > 0 && mismatch.is_empty() {
                let (name, version, hash) = (&pin.artifact_id, &pin.version, &pin.sha256);
                proposals.push(format!("{id:?}={name:?}@{version}#{hash}"));
            }
            let endpoint = json!({"artifactId":id,"version":pin.version,"sha256":pin.sha256});
            let target = json!({"instanceId":id,"pack":endpoint});
            instances.push(json!({"instanceId":id,"scope":pack.scope,"pack":endpoint,"imports":{},
                "instances":if mismatch == "alternative" && i == 1 {&[][..]} else {children.as_slice()}}));
            if matches!(mismatch, "upstream" | "alternative" | "dangling" | "bad_cycle") {
                children = vec![target.clone()];
            }
            if selected == Some(i) {
                import["re\u{0301}serve"] = target;
            }
            entries.push(entry);
        }
        match mismatch {
            "extra" => import["unreviewed"] = import["re\u{0301}serve"].clone(),
            "tenant" => instances[1]["scope"]["tenantId"] = json!("foreign"),
            "stale" => import["re\u{0301}serve"]["pack"]["sha256"] = json!("a".repeat(64)),
            "removed" => instances.truncate(1),
            "dangling" => instances[1]["instances"][0]["instanceId"] = json!("missing"),
            "downstream" => instances[1]["instances"] = json!([import["re\u{0301}serve"]]),
            "bad_cycle" => {
                let target = instances[1]["instances"][0].clone();
                instances[1]["imports"] = json!({" ": target});
            }
            _ => {}
        }
        instances[0]["imports"] = import;
        entries[0]["patch"]["payload"]["instances"] = json!(instances);
        let findings = diagnostics(&case);
        if mismatch == "legacy" {
            instances.push(json!({"instanceId":"broken"}));
            case["artifacts"][0]["patch"]["payload"]["instances"] = json!(instances);
        }
        let mut set = artifacts(&case, "artifacts");
        let review = norn_checker::artifact_set::review_pack_bindings;
        let items = review(&set, &[]).obligations;
        if blocked {
            case["artifacts"][0]["patch"]["payload"]["instances"][0]["imports"] = json!({});
            let unbound = review(&artifacts(&case, "artifacts"), &[]).obligations;
            assert_eq!(json!(unbound[0].reason), "missing_provider");
            assert_eq!(unbound[0].proposal_count, 0);
        }
        set.reverse();
        assert_eq!(items, review(&[], &set).obligations);
        assert!(items.iter().flat_map(|i| &i.conflicting_fields).eq(keys));
        if matches!(mismatch, "dependency" | "legacy" | "alternative") {
            let proposal = &items[0].proposals[0];
            assert_eq!(json!(proposal.effect), contract);
            assert_eq!(proposal.provider.instance_id, "retail.pack.node1");
            assert_eq!(items[0].required.is_some(), mismatch == "alternative");
        }
        if expected.ends_with("instance_cycle") && mismatch != "downstream" {
            assert_eq!(json!(items[0].reason), "cyclic_selection");
            assert_eq!(items[0].proposal_count, u64::from(mismatch == "alternative"));
        }
        let codes: Vec<_> = findings.iter().map(|d| d.code.as_str()).collect();
        let wanted = expected.split('+').filter(|c| !c.is_empty());
        let wanted: Vec<_> = wanted.map(|c| format!("core.composition.{c}")).collect();
        assert_eq!(codes, wanted.as_slice(), "{mismatch}: {findings:?}");
        assert!((!expected.is_empty() && !blocked) || items.is_empty());
        if mismatch.is_empty() && count > 0 && selected.is_none() {
            assert_eq!(items[0].proposals.len(), count.min(8));
            let message = &findings[0].message;
            proposals.sort_unstable();
            assert_eq!(proposals.len(), count);
            assert!(message.contains(&proposals[..count.min(8)].join(", ")));
            assert!(proposals.iter().skip(8).all(|p| !message.contains(p)));
            let notice = "showing first 8 of 10 compatible candidates";
            assert_eq!(message.contains(notice), count > 8);
        }
    }
}
