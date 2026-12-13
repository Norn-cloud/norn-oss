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
use norn_ir::{ArtifactEnvelope, ExtensionNamespace, PropertyTypeName};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

/// A case artifact: a fixture path, or `{fixture, patch}`.
fn artifact(entry: &Value) -> ArtifactEnvelope {
    let path = entry.as_str().or_else(|| entry["fixture"].as_str());
    let mut value = read_json(&fixtures().join(path.expect("fixture path")));
    if let Some(Value::Object(patch)) = entry.get("patch") {
        for (key, member) in patch {
            value[key] = member.clone();
        }
    }
    serde_json::from_value(value).expect("envelope should decode")
}

fn artifacts(case: &Value, key: &str) -> Vec<ArtifactEnvelope> {
    let entries = case[key].as_array();
    entries.map_or_default(|xs| xs.iter().map(artifact).collect())
}

fn located(f: norn_checker::Diagnostic) -> Vec<String> {
    let id = f.artifact_id.unwrap_or_default();
    let code = f.code.as_str().to_owned();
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
    let ns = case
        .get("tenant")
        .map(|t| ExtensionNamespace(t["namespace"].as_str().expect("namespace").to_owned()));
    let tenant = ns.as_ref().map(|namespace| TenantLayer {
        tenant_id: case["tenant"]["tenantId"].as_str().expect("tenantId"),
        namespace,
    });
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &base,
        tenant,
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
    norn_testkit::finite::check_property(paths, |path| {
        let case = read_json(&path);
        let expected: Vec<Vec<String>> =
            serde_json::from_value(case["expect"].clone()).expect("expect is a list of triples");
        assert_eq!(run(&case), expected, "{path:?}");
    });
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

#[test]
fn pack_pin_1_generated_graph_cycles_refuse() {
    crate::checker_fixture::hegel(256, |tc| {
        let cycle = tc.draw(gs::booleans());
        let suffix = tc.draw(gs::from_regex("[a-z0-9]{1,12}"));

        let mut case = instance_case(cycle, &suffix);
        let findings = run(&case);
        assert_eq!(
            findings
                .iter()
                .any(|finding| finding[1] == "core.composition.instance_cycle"),
            cycle
        );
        let (set, roots) = (
            artifacts(&case, "artifacts"),
            ["retail.pack.core".to_owned()].into(),
        );
        let sealed = norn_checker::artifact_set::protected_closure(&set, &roots);
        assert_eq!(sealed.is_err(), cycle);
        if !cycle {
            assert!(
                findings.is_empty()
                    && sealed
                        .expect("resolved")
                        .iter()
                        .any(|a| a.artifact_id == "retail.pack.leaf")
            );
            let mut stale = case["artifacts"][0]["patch"]["payload"]["instances"][1].clone();
            let mut blank = stale.clone();
            (
                stale["instanceId"],
                stale["pack"]["sha256"],
                blank["scope"]["tenantId"],
            ) = (
                json!(format!("b:e\u{301}:{suffix}")),
                json!("a".repeat(64)),
                json!(" "),
            );
            case["artifacts"][0]["patch"]["payload"]["instances"]
                .as_array_mut()
                .expect("instances")
                .push(stale.clone());
            let dup = run(&case);
            assert!(
                dup.iter()
                    .any(|f| f[1] == "core.composition.duplicate_instance")
                    && dup.iter().any(|f| f[1] == "core.composition.unresolved_pin"
                        && f[2] == "/payload/instances/0")
            );
            for bad in [
                json!({}),
                json!([{"instanceId":suffix}]),
                json!([stale]),
                json!([blank]),
            ] {
                case["artifacts"][0]["patch"]["payload"]["instances"] = bad;
                let invalid = artifacts(&case, "artifacts");
                let errors = norn_checker::artifact_set::protected_closure(&invalid, &roots)
                    .expect_err("missing or stale pin");
                assert_eq!(
                    errors,
                    norn_checker::artifact_set::review_pack_bindings(&invalid, &[]).findings
                );
            }
        }
    });
}

#[test]
fn param_exact_generated_active_set_is_unique() {
    crate::checker_fixture::hegel(256, |tc| {
        let rows = tc.draw(
            gs::vecs(norn_testkit::hegel::tuples!(
                gs::integers::<i64>().min_value(0i64).max_value(99),
                gs::optional(gs::integers::<i64>().min_value(0i64).max_value(99)),
                gs::integers::<u64>().max_value(9)
            ))
            .max_size(7),
        );
        let at = tc.draw(gs::integers::<i64>().min_value(0i64).max_value(99));
        let snapshot = tc.draw(gs::integers::<u64>().max_value(9));

        use norn_checker::parameter::{ParameterError, ParameterWindow, unique_active};
        let windows: Vec<_> = rows
            .iter()
            .map(|&(from, to, revision)| ParameterWindow {
                from: (from, 0),
                to: to.map(|x| (x, 0)),
                revision,
            })
            .collect();
        let actual = unique_active(&windows, (at, 0), snapshot);
        let active: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, (from, to, revision))| {
                *revision <= snapshot && *from <= at && to.is_none_or(|end| at < end)
            })
            .map(|(i, _)| i)
            .collect();
        let expected = if rows
            .iter()
            .any(|(from, to, _)| to.is_some_and(|end| end <= *from))
        {
            Err(ParameterError::Invalid)
        } else {
            match active.as_slice() {
                [] => Ok(None),
                [one] => Ok(Some(*one)),
                _ => Err(ParameterError::Ambiguous),
            }
        };
        assert_eq!(actual, expected);
    });
}
