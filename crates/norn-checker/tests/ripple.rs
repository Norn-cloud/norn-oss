use crate::ir_fixture as ir;
use norn_checker::decode_artifact_json;
use norn_checker::ripple::{
    ImpactKind, RIPPLE_FORMAT, RippleStatus, compute_ripple_effects,
    compute_ripple_effects_with_budget,
};
use norn_datalog::graph::Budget;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

#[allow(clippy::expect_used, reason = "test fixture helper")]
fn envelope(
    artifact_id: &str,
    kind: &str,
    dependency: Option<(&str, &str)>,
    payload: Value,
) -> ArtifactEnvelope {
    let namespace = artifact_id.split('.').next().unwrap_or("demo");
    let name = artifact_id.rsplit('.').next().unwrap_or(artifact_id);
    let value = ir::Envelope::draft(artifact_id, kind, namespace, name, "0.1.0")
        .scoped(ir::demo_scope())
        .authored(None)
        .depending_on(json!(
            dependency
                .map(|(id, kind)| ir::dependency(id, kind, "0.1.0"))
                .into_iter()
                .collect::<Vec<_>>()
        ))
        .payload(payload);
    decode_artifact_json(&value).expect("test envelope decodes")
}

fn entity(id: &str, parent: Option<&str>, dependency: Option<&str>) -> ArtifactEnvelope {
    let mut object = ir::object_type(id, json!([ir::primitive_property("id", "text")]));
    if let Some(parent) = parent
        && let Some(fields) = object.as_object_mut()
    {
        fields.insert("extends".into(), json!(parent));
    }
    envelope(
        id,
        "entity",
        dependency.map(|id| (id, "entity")),
        ir::entity(object),
    )
}

fn action(id: &str, action_id: &str, object: &str) -> ArtifactEnvelope {
    envelope(
        id,
        "action",
        Some((object, "entity")),
        json!({
            "actionId": action_id, "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true,
            "inputSchema": ir::closed_schema(json!({ "id": { "type": "string" } }), &["id"]),
            "outputSchema": ir::closed_schema(json!({ "ok": { "type": "boolean" } }), &["ok"]),
            "writes": [{ "entityKind": object, "change": "modified" }],
            "effectProgram": {
                "kind": "upsert_input_object", "objectIdField": "id", "objectKind": object,
                "entityArtifactId": object, "entityArtifactVersion": "0.1.0"
            }
        }),
    )
}

const ROOT: &str = "core.Holding";
const METAL: &str = "jewelry.Metal";
const MELT: &str = "jewelry.melt.action";
const LAW: &str = "jewelry.purity.law";
const WIDGET: &str = "jewelry.melt.widget";

fn chain() -> [ArtifactEnvelope; 5] {
    [
        entity(ROOT, None, None),
        entity(METAL, Some(ROOT), Some(ROOT)),
        action(MELT, "jewelry.melt", METAL),
        envelope(
            LAW,
            "law",
            Some((MELT, "action")),
            json!({
                "lawVersion": "0.1", "id": "jewelry.purity", "owner": "treasury",
                "rationale": "Purity law must hold after every melt",
                "subject": METAL, "scope": { "root": { "kind": "entity", "id": METAL }, "objectTypes": [METAL] },
                "modality": { "kind": "always" }, "response": { "kind": "action", "artifactId": MELT },
                "severity": "error", "provenance": { "source": "authoring_sdk" }
            }),
        ),
        envelope(
            WIDGET,
            "widget",
            Some((MELT, "action")),
            json!({
                "widgetVersion": "0.1", "widgetId": "jewelry.melt_page", "dataDependencies": [],
                "viewStates": [{ "stateId": "ready", "kind": "ready" }],
                "actionBindings": [{
                    "bindingId": "run_melt", "actionId": "jewelry.melt",
                    "label": "Melt", "requiredPermissions": ["jewelry:melt"]
                }],
                "permissions": []
            }),
        ),
    ]
}

#[test]
#[allow(clippy::expect_used, reason = "expected ripple entries must exist")]
fn multi_hop_transitive_ripple_across_core_subtype_action_law_widget() {
    let set = chain();
    let report = compute_ripple_effects(&set, &set, &[ROOT.into()]);
    assert_eq!(report.status, RippleStatus::Exact);
    assert!(report.budget_exceeded.is_none());
    assert_eq!(report.roots, [ROOT]);
    for (id, kind, via) in [
        (ROOT, ImpactKind::DirectChange, &[ROOT][..]),
        (METAL, ImpactKind::SpecializationAffected, &[ROOT, METAL]),
        (MELT, ImpactKind::WriterAffected, &[ROOT, METAL, MELT]),
        (
            WIDGET,
            ImpactKind::ProjectionOrUiAffected,
            &[ROOT, METAL, MELT, WIDGET],
        ),
        (LAW, ImpactKind::LawAffected, &[]),
    ] {
        let entry = report
            .ripples
            .iter()
            .find(|ripple| ripple.artifact_id == id)
            .expect(id);
        assert_eq!(entry.impact_kind, kind, "{id}");
        if id == LAW {
            assert_eq!(entry.via.first().map(String::as_str), Some(ROOT));
            assert_eq!(entry.via.last().map(String::as_str), Some(LAW));
        } else {
            assert_eq!(entry.via, via, "{id}");
        }
        if [METAL, LAW].contains(&id) {
            assert_eq!(entry.triggered_by, [ROOT], "{id}");
        }
    }
    let from_action = compute_ripple_effects(&set, &set, &[MELT.into()]);
    assert_eq!(from_action.status, RippleStatus::Exact);
    assert!(
        from_action
            .ripples
            .iter()
            .map(|r| r.artifact_id.as_str())
            .eq([MELT, WIDGET, LAW])
    );
    let wire = report.to_json_value();
    assert_eq!(wire["format"], RIPPLE_FORMAT);
    assert_eq!(wire["status"], "exact");
}

#[test]
#[allow(clippy::expect_used, reason = "test assertion")]
fn removed_dependency_marks_dependents_as_broken() {
    let base = entity("core.Item", None, None);
    let action = action("app.create_item", "app.create_item", "core.Item");
    let before = [base, action.clone()];
    let after = [action];
    let report = compute_ripple_effects(&before, &after, &[]);
    assert_eq!(report.status, RippleStatus::Exact);
    assert_eq!(report.roots, vec!["core.Item".to_owned()]);

    let broken = report
        .ripples
        .iter()
        .find(|entry| entry.artifact_id == "app.create_item")
        .expect("dependent action is reported");
    assert_eq!(broken.impact_kind, ImpactKind::RemovedDependencyBroken);
    assert_eq!(broken.triggered_by, vec!["core.Item"]);
    assert_eq!(broken.via, vec!["core.Item", "app.create_item"]);
}

#[test]
fn cycle_safe_and_input_order_independent_deterministic_ordering() {
    let set = [
        entity("cycle.A", None, Some("cycle.B")),
        entity("cycle.B", None, Some("cycle.A")),
        entity("cycle.C", Some("cycle.B"), Some("cycle.B")),
    ];
    let reverse = set.clone().into_iter().rev().collect::<Vec<_>>();
    let forward = compute_ripple_effects(&set, &set, &["cycle.A".into()]);
    let reversed = compute_ripple_effects(&reverse, &reverse, &["cycle.A".into()]);
    assert_eq!(forward.status, RippleStatus::Exact);
    assert_eq!(forward, reversed);
    assert!(
        forward
            .ripples
            .iter()
            .map(|r| r.artifact_id.as_str())
            .eq(["cycle.A", "cycle.B", "cycle.C"])
    );
    assert!(
        forward
            .ripples
            .get(2)
            .is_some_and(|entry| entry.via == ["cycle.A", "cycle.B", "cycle.C"])
    );
}

#[test]
#[allow(clippy::expect_used, reason = "budget refusal details must exist")]
fn budget_exhaustion_fails_closed_with_unknown_and_no_silent_truncation() {
    let projected = chain();
    let simple = [
        entity("b.A", None, None),
        entity("b.B", Some("b.A"), Some("b.A")),
        entity("b.C", Some("b.B"), Some("b.B")),
    ];
    for (resource, limit, max_nodes, max_edges, max_steps) in [
        ("nodes", 2, 2, 100, 1000),
        ("edges", 1, 10, 1, 1000),
        ("steps", 1, 10, 10, 1),
        ("steps", 4, 100, 100, 4),
    ] {
        let (set, root) = if max_steps == 4 {
            (projected.as_slice(), ROOT)
        } else {
            (simple.as_slice(), "b.A")
        };
        let report = compute_ripple_effects_with_budget(
            set,
            set,
            &[root.into()],
            Budget {
                max_nodes,
                max_edges,
                max_steps,
            },
        );
        assert_eq!(report.status, RippleStatus::Unknown, "{resource}");
        assert!(report.ripples.is_empty(), "{resource}");
        let refusal = report.budget_exceeded.expect("budget refusal");
        assert_eq!(refusal.resource, resource);
        assert_eq!(refusal.limit, limit);
        if max_steps == 4 {
            assert!(report.reason.is_some());
        }
    }
}

#[test]
#[allow(clippy::expect_used, reason = "test assertion")]
fn malformed_artifact_projection_error_fails_closed_with_unknown() {
    let valid = entity("err.Base", None, None);
    let malformed = envelope(
        "err.Broken",
        "entity",
        Some(("err.Base", "entity")),
        ir::entity(json!("not-an-object")),
    );
    let set = vec![valid, malformed];

    let report = compute_ripple_effects(&set, &set, &["err.Base".to_owned()]);
    assert_eq!(report.status, RippleStatus::Unknown);
    assert_eq!(report.ripples, Vec::new());
    assert!(report.budget_exceeded.is_none());
    let reason = report
        .reason
        .as_deref()
        .expect("projection error must record an explicit reason");
    assert!(
        reason.contains("err.Broken"),
        "expected malformed artifact id in reason, got: {reason}"
    );
}
