//! Shared fixture loaders and builders for `tests/core_preservation.rs`.

use crate::ir_fixture as ir;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use norn_checker::{Diagnostic, EntityArtifactSetContext, check_artifact_set};
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};

pub(crate) fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[allow(
    clippy::panic,
    reason = "test fixture loader panics on unreadable or malformed JSON"
)]
pub(crate) fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("{} should be readable: {error}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{} should be valid JSON: {error}", path.display()))
}

#[allow(clippy::expect_used, reason = "test fixture envelope must decode")]
pub(crate) fn decode_envelopes(values: Vec<Value>) -> Vec<ArtifactEnvelope> {
    values
        .into_iter()
        .map(|value| serde_json::from_value(value).expect("artifact envelope decodes"))
        .collect()
}

#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "test fixture pack directory must exist and be readable"
)]
pub(crate) fn load_pack_values(pack: &str) -> Vec<Value> {
    let dir = repo_root()
        .join("registry/packs")
        .join(pack)
        .join("artifacts");
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("{} should exist: {error}", dir.display()))
        .map(|entry| entry.expect("artifact entry").path())
        .collect();
    paths.sort();
    paths.iter().map(|path| read_json(path)).collect()
}

pub(crate) fn core_base_values() -> Vec<Value> {
    let core = repo_root().join("registry/core/artifacts");
    let rea = repo_root().join("registry/packs/rea/artifacts");
    let rea_files = [
        "core.Agent.interface.json",
        "core.AgentRole.interface.json",
        "core.Resource.interface.json",
        "core.Commitment.interface.json",
        "core.Hold.interface.json",
        "core.EconomicEvent.interface.json",
        "core.LedgerEffect.interface.json",
        "core.Claim.interface.json",
        "core.HoldableResource.interface.json",
        "core.ValuedEvent.interface.json",
        "core.ValuedLedgerEffect.interface.json",
        "core.ReversibleEvent.interface.json",
        "core.EconomicEvent.reversal_matches_original.law.json",
        "core.Hold.measure_matches_resource.law.json",
        "core.HoldableResource.open_holds_within_quantity.law.json",
        "core.ReversibleEvent.no_reversal_of_reversal.law.json",
        "core.ReversibleEvent.reversal_flag_requires_link.law.json",
        "core.ValuedEvent.effects_balance.law.json",
        "core.ValuedLedgerEffect.currency_matches_event.law.json",
        "rea.profile.json",
    ];
    let core_files = [
        "core.TimeInterval.interface.json",
        "core.value_types.entity.json",
        "std.value_types.entity.json",
        "core.units.json",
        "core.time.json",
        "core.profile.json",
    ];
    let mut values: Vec<Value> = rea_files
        .iter()
        .map(|name| read_json(&rea.join(name)))
        .chain(core_files.iter().map(|name| read_json(&core.join(name))))
        .collect();
    values.push(read_json(
        &repo_root().join("registry/privacy/artifacts/privacy.markings.entity.json"),
    ));
    values.push(
        ir::Envelope::draft(
            "core.extra_markings.entity",
            "entity",
            "core",
            "Core extra markings",
            "0.1.0",
        )
        .active()
        .payload(json!({
            "entityVersion": "2.0",
            "markings": [{ "id": "pii.personal", "label": "Personal PII", "severity": "high", "category": "pii.personal", "mask": { "kind": "redacted" } }]
        })),
    );
    values
}

pub(crate) fn check_over_core(artifacts: Vec<Value>) -> Vec<Diagnostic> {
    let base = decode_envelopes(core_base_values());
    let candidates = decode_envelopes(artifacts);
    let registry = BTreeSet::<PropertyTypeName>::new();
    check_artifact_set(
        &candidates,
        &EntityArtifactSetContext {
            registry: &registry,
            base: &base,
            tenant: None,
        },
    )
}

pub(crate) fn errors_of(findings: &[Diagnostic]) -> Vec<&Diagnostic> {
    findings.iter().filter(|d| d.is_error()).collect()
}

#[allow(
    clippy::panic,
    reason = "test fixture lookup panics if artifact is missing"
)]
pub(crate) fn find_mut<'a>(values: &'a mut [Value], artifact_id: &str) -> &'a mut Value {
    values
        .iter_mut()
        .find(|value| value["artifactId"] == artifact_id)
        .unwrap_or_else(|| panic!("fixture {artifact_id} not found"))
}

pub(crate) fn core_predicate_law(
    artifact_id: &str,
    law_id: &str,
    subject: &str,
    dep_artifact_id: &str,
    expression: &str,
) -> Value {
    ir::Envelope::draft(artifact_id, "law", "core", law_id, "0.1.0")
        .active()
        .depending_on(json!([{ "artifactId": dep_artifact_id, "kind": "entity", "version": "0.2.0", "required": true }]))
        .payload(json!({
            "lawVersion": "0.1", "id": law_id, "owner": "core", "severity": "error",
            "rationale": "Test constitutional core law", "provenance": { "source": "system" },
            "scope": { "root": { "kind": "pack", "id": "core" }, "objectTypes": [subject] },
            "subject": subject, "modality": { "kind": "always" },
            "response": { "kind": "predicate", "expression": expression }
        }))
}

pub(crate) fn deontic_rule_json(
    law_id: &str,
    subject: &str,
    artifact_id: &str,
    index: usize,
    modality: &str,
    law_modality: &str,
    defeated_by: &[&str],
) -> Value {
    let owner = if law_id.starts_with("core.") {
        "core"
    } else {
        "acme"
    };
    json!({
        "law": {
            "lawVersion": "0.1", "id": law_id, "owner": owner, "severity": "error",
            "rationale": "Normative precedence regression test rule", "provenance": { "source": "system" },
            "scope": { "root": { "kind": "company", "id": "acme" }, "objectTypes": [subject] },
            "subject": subject, "modality": { "kind": law_modality },
            "response": { "kind": "predicate", "expression": "self.paid" }
        },
        "modality": modality, "authorityId": "authority.test", "authorityVersion": "1.0.0",
        "source": { "artifactId": artifact_id, "pointer": format!("/payload/extensions/norn.normative~11.0.0/{index}") },
        "defeatedBy": defeated_by
    })
}

pub(crate) fn boolean_entity_envelope(
    artifact_id: &str,
    object_name: &str,
    rules: &Value,
) -> Value {
    let namespace = object_name.split('.').next().unwrap_or("core");
    ir::Envelope::draft(artifact_id, "entity", namespace, object_name, "0.1.0")
        .active()
        .payload(json!({
            "entityVersion": "2.0",
            "objectType": { "name": object_name, "properties": [ir::primitive_property("paid", "boolean")] },
            "extensions": { "norn.normative/1.0.0": rules }
        }))
}

fn single_expr_graph(name: &str, key: &str, expr: &str) -> Value {
    json!({
        "nodes": [
            { "id": "in", "name": "Input", "type": "inputNode", "position": { "x": 0, "y": 0 } },
            { "id": "expr", "name": name, "type": "expressionNode", "position": { "x": 100, "y": 0 }, "content": { "expressions": [{ "id": "e1", "key": key, "value": expr }] } },
            { "id": "out", "name": "Output", "type": "outputNode", "position": { "x": 200, "y": 0 } }
        ],
        "edges": [{ "id": "e_in", "sourceId": "in", "targetId": "expr" }, { "id": "e_out", "sourceId": "expr", "targetId": "out" }]
    })
}

#[allow(clippy::indexing_slicing, reason = "test fixture JSON mutation")]
pub(crate) fn sync_links_rule(
    artifact_id: &str,
    rule_id: &str,
    links_expr: &str,
    required_links: bool,
) -> Value {
    let mut rule =
        read_json(&repo_root().join("fixtures/rule-ir-v2/valid/purchase-order-approval.rule.json"));
    rule["artifactId"] = json!(artifact_id);
    rule["namespace"] = json!("compute");
    rule["lifecycle"] = json!("active");
    rule["scope"] = json!({});
    rule["dependencies"] = json!([
        ir::dependency("compute.QuotaHold.entity", "entity", "0.1.0"),
        ir::dependency("compute.TokenPool.entity", "entity", "0.1.0")
    ]);
    rule["payload"]["ruleId"] = json!(rule_id);
    rule["payload"]["contract"] = json!("decide");
    rule["payload"]["outputSchema"] = json!({
        "type": "object",
        "properties": {
            "links": { "type": "array", "items": ir::closed_schema(json!({ "op": { "type": "string", "enum": ["add"] }, "sourceType": { "type": "string", "enum": ["compute.QuotaHold"] }, "sourceKey": { "type": "string" }, "link": { "type": "string", "enum": ["resource"] }, "targetType": { "type": "string", "enum": ["compute.TokenPool"] }, "targetKey": { "type": "string" } }), &["op", "sourceType", "sourceKey", "link", "targetType", "targetKey"]) }
        },
        "required": if required_links { json!(["links"]) } else { json!([]) },
        "additionalProperties": false
    });
    rule["payload"]["graph"] = single_expr_graph("Emit links", "links", links_expr);
    rule
}

#[allow(clippy::indexing_slicing, reason = "test fixture JSON mutation")]
pub(crate) fn custom_widened_hold_interface() -> Value {
    let mut custom_iface =
        read_json(&repo_root().join("registry/packs/rea/artifacts/core.Hold.interface.json"));
    custom_iface["artifactId"] = json!("acme.CustomHold.interface");
    custom_iface["namespace"] = json!("acme");
    custom_iface["name"] = json!("CustomHold");
    custom_iface["payload"]["interface"]["name"] = json!("acme.CustomHold");
    custom_iface["payload"]["interface"]["extends"] = json!(["core.Hold"]);
    for field in ["properties", "invariants", "lifecycles"] {
        custom_iface["payload"]["interface"][field] = json!([]);
    }
    custom_iface["payload"]["interface"]["links"] = json!([{ "id": "resource", "target": "core.Resource", "cardinality": { "to": "many", "from": "many", "required": false } }]);
    custom_iface
}

#[allow(clippy::indexing_slicing, reason = "test fixture JSON mutation")]
pub(crate) fn zero_hold_literal_rule() -> Value {
    let mut rule =
        read_json(&repo_root().join("fixtures/rule-ir-v2/valid/purchase-order-approval.rule.json"));
    rule["artifactId"] = json!("compute.zero_hold.rule");
    rule["namespace"] = json!("compute");
    rule["scope"] = json!({});
    rule["dependencies"] = json!([ir::dependency(
        "compute.QuotaHold.entity",
        "entity",
        "0.1.0"
    )]);
    rule["payload"]["ruleId"] = json!("compute.rule.zero_hold");
    rule["payload"]["outputSchema"] = ir::closed_schema(
        json!({ "facts": { "type": "array", "items": ir::closed_schema(json!({ "op": { "type": "string", "enum": ["set"] }, "objectType": { "type": "string", "enum": ["compute.QuotaHold"] }, "key": { "type": "string" }, "property": { "type": "string", "enum": ["quantity"] }, "value": { "type": "number" } }), &["op", "objectType", "key", "property", "value"]) } }),
        &["facts"],
    );
    rule["payload"]["graph"] = single_expr_graph(
        "Emit zero quantity",
        "facts",
        "[{ op: 'set', objectType: 'compute.QuotaHold', key: 'h1', property: 'quantity', value: 0 }]",
    );
    rule
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test action fixture arrays and JSON mutation"
)]
pub(crate) fn pack_with_place_sync_rule(
    rule_artifact_id: &str,
    rule_id: &str,
    links_expr: &str,
    required_links: bool,
) -> Vec<Value> {
    let mut pack = load_pack_values("compute-units");
    let rule = sync_links_rule(rule_artifact_id, rule_id, links_expr, required_links);
    let place = find_mut(&mut pack, "compute.quota_hold.place.action");
    place["dependencies"]
        .as_array_mut()
        .expect("dependencies array")
        .push(json!({ "artifactId": rule_artifact_id, "kind": "rule", "version": "0.1.0", "required": true }));
    place["payload"]["createLinks"]
        .as_array_mut()
        .expect("createLinks array")
        .retain(|binding| binding["link"] != "resource");
    place["payload"]["synchronousRule"] =
        json!({ "artifactId": rule_artifact_id, "version": "0.1.0" });
    pack.push(rule);
    pack
}

/// PROFILE-PIN-1: a profile pin over `members` exporting `laws`, so a test can
/// install its own protected profile (protection is never by name).
#[allow(
    clippy::expect_used,
    reason = "test fixture members must decode and digest"
)]
pub(crate) fn profile_pin(profile_id: &str, members: &[Value], laws: &[&str]) -> Value {
    use norn_checker::core_preservation::profile::{
        PROFILE_SLOT, PinnedMember, member_digest, profile_digest,
    };
    let envelopes = decode_envelopes(members.to_vec());
    let pinned: Vec<PinnedMember> = envelopes
        .iter()
        .map(|artifact| PinnedMember {
            artifact_id: artifact.artifact_id.clone(),
            version: artifact.version.clone(),
            digest: member_digest(artifact).expect("member digest"),
        })
        .collect();
    let laws: Vec<String> = laws.iter().map(|law| (*law).to_owned()).collect();
    let digest = profile_digest(profile_id, "0.1.0", &pinned, &laws).expect("pin digest");
    let members: Vec<Value> = pinned
        .iter()
        .map(|m| json!({ "artifactId": m.artifact_id, "version": m.version, "digest": m.digest }))
        .collect();
    let artifacts: Vec<Value> = envelopes
        .iter()
        .map(|a| json!({ "artifactId": a.artifact_id, "kind": serde_json::to_value(a.kind()).expect("kind"), "version": a.version }))
        .collect();
    json!({
        "irVersion": "0.1", "artifactId": format!("{profile_id}.profile"), "kind": "business_pack",
        "namespace": profile_id.split('.').next().expect("namespace"), "name": "Test profile pin",
        "version": "0.1.0", "lifecycle": "active", "scope": {}, "dependencies": [],
        "provenance": { "source": "system" },
        "payload": {
            "packId": profile_id, "packVersion": "0.1.0", "packKind": "composition",
            "artifacts": artifacts,
            "extensions": { PROFILE_SLOT: { "members": members, "laws": laws, "digest": digest } }
        }
    })
}
