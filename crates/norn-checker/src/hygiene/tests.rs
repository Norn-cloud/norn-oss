use norn_ir::{ArtifactDependency, ArtifactKind};

use super::*;
use serde_json::{Value, json};

fn artifact(kind: &str, id: &str, payload: Value) -> ArtifactEnvelope {
    let mut env = json!({
        "irVersion": "1.0", "artifactId": id, "kind": kind, "namespace": "demo",
        "name": id, "version": "1.0.0", "lifecycle": "active", "scope": {},
        "dependencies": [], "provenance": {"source": "authoring_sdk"}
    });
    env["payload"] = payload;
    serde_json::from_value(env).unwrap()
}

fn object(id: &str, definition: Value) -> ArtifactEnvelope {
    let mut definition = definition;
    definition["name"] = json!(id);
    artifact(
        "entity",
        id,
        json!({"entityVersion": "2.0", "objectType": definition}),
    )
}

fn cell() -> HygieneConfig {
    HygieneConfig {
        bundle_mode: BundleMode::AssembledCell,
        ..HygieneConfig::default()
    }
}

fn by_code<'a>(report: &'a HygieneReport, suffix: &str) -> Vec<&'a Diagnostic> {
    let code = format!("NORN-HYGIENE-{suffix}");
    report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code.as_str() == code)
        .collect()
}

#[test]
fn dead_declarations_and_closed_world_mode() {
    let docs = [
        object(
            "demo.Order",
            json!({
                "properties": [
                    {"id": "stale", "type": {"kind": "text"}, "default": "old"},
                    {"id": "audit", "type": {"kind": "text"}, "default": "log", "auditOnly": true},
                    {"id": "uninitialized", "type": {"kind": "text"}}
                ],
                "links": [{"id": "items", "target": "demo.Item"}]
            }),
        ),
        object("demo.Item", json!({})),
        artifact(
            "law",
            "demo.law",
            json!({"subject": "demo.Order", "condition": "self.uninitialized == 'x'"}),
        ),
        artifact("action", "demo.abandoned", json!({"actionId": "abandoned"})),
        artifact("action", "demo.granted", json!({"actionId": "granted"})),
        artifact(
            "policy",
            "demo.access",
            json!({"rules": [{"actions": ["granted"]}]}),
        ),
        artifact(
            "connector",
            "demo.connector",
            json!({"mappings": [{"targetObjectKind": "demo.Item"}]}),
        ),
    ];
    let report = analyze_ontology_hygiene(&docs, &cell());
    for (code, count, text) in [
        ("DEAD-OBJECT", 1, "demo.Order"),
        ("DEAD-PROPERTY", 2, "uninitialized"),
        ("DEAD-ACTION", 1, "abandoned"),
        ("DEAD-LINK", 1, "items"),
        ("UNUSED-CONNECTOR", 1, "demo.connector"),
    ] {
        let findings = by_code(&report, code);
        assert_eq!(findings.len(), count, "{findings:?}");
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.contains(text))
        );
        assert_eq!(
            report.health.diagnostic_counts[&format!("NORN-HYGIENE-{code}")],
            count
        );
    }
    assert_eq!(
        analyze_ontology_hygiene(&docs, &HygieneConfig::default()).diagnostics,
        Vec::<Diagnostic>::new()
    );
}

#[test]
fn lifecycle_and_enum_diagnostics() {
    let docs = [
        object(
            "demo.Refund",
            json!({
                "properties": [{
                    "id": "state",
                    "type": {
                        "kind": "enum",
                        "values": [
                            {"value": "open"}, {"value": "paid"},
                            {"value": "orphan"}, {"value": "retired"},
                            {"value": "ghost_a"}, {"value": "ghost_b"}
                        ]
                    }
                }],
                "lifecycles": [{
                    "property": "state",
                    "initial": ["open"],
                    "terminal": ["paid", "retired"],
                    "transitions": [
                        {"id": "pay", "from": ["open"], "to": "paid"},
                        {"id": "loop_ab", "from": ["ghost_a"], "to": "ghost_b"},
                        {"id": "loop_ba", "from": ["ghost_b"], "to": "ghost_a"}
                    ]
                }]
            }),
        ),
        artifact(
            "action",
            "demo.pay",
            json!({
                "actionId": "pay",
                "effectProgram": {
                    "kind": "fire_transition",
                    "objectKind": "demo.Refund",
                    "lifecycle": "state",
                    "transition": "pay"
                }
            }),
        ),
        artifact(
            "law",
            "demo.law",
            json!({"subject": "demo.Refund", "condition": "self.state != 'retired'"}),
        ),
    ];
    let report = analyze_ontology_hygiene(&docs, &cell());
    for (code, count) in [
        ("UNREACHABLE-STATE", 4),
        ("DEAD-END-STATE", 1),
        ("DEAD-LITERAL", 3),
    ] {
        let findings = by_code(&report, code);
        assert_eq!(findings.len(), count, "{findings:?}");
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.contains("`orphan`"))
        );
    }
    let unreachable = by_code(&report, "UNREACHABLE-STATE");
    assert!(unreachable.iter().any(|f| f.message.contains("`ghost_a`")));
    assert!(unreachable.iter().any(|f| f.message.contains("`ghost_b`")));
}

#[test]
fn detects_missing_guard_law_and_access_slots() {
    let make = |id: &str, guarded: bool, distinct: Value| {
        let object = if id == "updateInvoice" {
            "demo.Invoice"
        } else {
            "demo.Refund"
        };
        let mut payload = json!({
            "actionId": id,
            "effectProgram": {
                "kind": "upsert_input_object",
                "objectKind": object,
                "objectIdField": "key"
            },
            "inputSchema": {"properties": {"key": {}, "approved": {}, "amount": {}}},
            "distinctFrom": distinct
        });
        if guarded {
            payload["preconditions"] = json!(["supervisorSigned"]);
            payload["lawChecks"] = json!(["demo.refundLimit"]);
            payload["access"] = json!({"artifactId": "demo.approval"});
            payload["approval"] = json!(true);
        }
        artifact("action", id, payload)
    };
    let docs = [
        make("approveRefund", true, json!([])),
        make("approveUrgentRefund", false, json!([])),
        make("updateInvoice", false, json!([])),
    ];
    let report = analyze_ontology_hygiene(&docs, &HygieneConfig::default());
    let findings = by_code(&report, "MISSING-GUARD");
    assert_eq!(findings.len(), 1);
    let finding = findings[0];
    assert!(finding.is_error());
    assert_eq!(finding.artifact_id.as_deref(), Some("approveUrgentRefund"));
    for gate in [
        "supervisorSigned",
        "demo.refundLimit",
        "demo.approval",
        "approval `required`",
    ] {
        assert!(finding.message.contains(gate));
    }
    let waived = [
        make("approveRefund", true, json!([])),
        make(
            "approveUrgentRefund",
            false,
            json!([{"target": "approveRefund", "reason": "emergency fast-path"}]),
        ),
    ];
    assert_eq!(
        by_code(
            &analyze_ontology_hygiene(&waived, &HygieneConfig::default()),
            "MISSING-GUARD"
        ),
        Vec::<&Diagnostic>::new()
    );
    let blank_reason = [
        make("approveRefund", true, json!([])),
        make(
            "approveUrgentRefund",
            false,
            json!([{"target": "approveRefund", "reason": "   "}]),
        ),
    ];
    assert_eq!(
        by_code(
            &analyze_ontology_hygiene(&blank_reason, &HygieneConfig::default()),
            "MISSING-GUARD"
        )
        .len(),
        1
    );
}

#[test]
fn distinct_from_waiver_and_type_slots() {
    let shape = |waivers: Value, ty: &str| {
        json!({
            "properties":[{"id":"amount","type":{"kind":ty}}],"distinctFrom":waivers
        })
    };
    for (waivers, ty, count) in [
        (json!([]), "integer", 1),
        (
            json!([{"target":"demo.A","reason":"separate lifecycle"}]),
            "integer",
            0,
        ),
        (json!([{"target":"demo.A","reason":" "}]), "integer", 1),
        (json!([]), "boolean", 0),
    ] {
        let docs = [
            object("demo.A", shape(json!([]), "integer")),
            object("demo.B", shape(waivers, ty)),
        ];
        let report = analyze_ontology_hygiene(&docs, &HygieneConfig::default());
        assert_eq!(by_code(&report, "NEAR-DUPLICATE-OBJECT").len(), count);
    }
}

#[test]
fn compares_decision_and_flow_branches_by_slot() {
    for rule in ["review", "review.flow"] {
        let docs = [artifact(
            "rule",
            "demo.rule",
            json!({
                "ruleId": rule,
                "graph": {"nodes": [{"type": "decisionTableNode", "content": {
                    "inputs": [{"id": "guard", "field": "order"}],
                    "outputs": [{"id": "choice", "field": "outcome"}],
                    "rules": [
                        {"_id": "a", "guard": "self.amount > 0 && self.active",
                         "choice": "'approved'"},
                        {"_id": "b", "guard": "self.amount > 1 && self.active",
                         "choice": "'approved'"},
                        {"_id": "c", "guard": "false", "choice": "'declined'"}
                    ]
                }}]}
            }),
        )];
        let report = analyze_ontology_hygiene(&docs, &HygieneConfig::default());
        let findings = by_code(&report, "DUPLICATE-FLOW-BRANCH");
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(
            findings[0].span.as_ref().map(|span| span.pointer.as_str()),
            Some("/payload/graph/nodes/0/content/rules/0")
        );
    }
}

#[test]
fn egress_registry_owns_the_canonical_host() {
    let mut config = HygieneConfig::default();
    config
        .certified_connector_hosts
        .insert("api-example.test".into(), "demo.certified".into());
    let docs = [
        artifact(
            "connector",
            "demo.certified",
            json!({"certified": true, "resources": [{"endpoint": "https://api-example.test/v1"}]}),
        ),
        artifact(
            "action",
            "demo.custom",
            json!({"effect": {"kind": "HTTP", "url": "HTTPS://user@API-EXAMPLE.TEST.:8443/a"}}),
        ),
        artifact(
            "action",
            "demo.hook",
            json!({"webhookUrl": "https://api-example.test/hook"}),
        ),
        artifact(
            "action",
            "demo.other",
            json!({"webhook": {"url": "https://other-example.test"}}),
        ),
    ];
    let report = analyze_ontology_hygiene(&docs, &config);
    let findings = by_code(&report, "SHADOW-CONNECTOR");
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(findings.iter().all(|f| f.is_error()));
    assert_eq!(
        by_code(
            &analyze_ontology_hygiene(&docs, &HygieneConfig::default()),
            "SHADOW-CONNECTOR"
        )
        .len(),
        2
    );
    config
        .egress_waivers
        .insert(("demo.custom".into(), "API-EXAMPLE.TEST.".into()));
    config
        .egress_waivers
        .insert(("demo.hook".into(), "api-example.test".into()));
    assert_eq!(
        by_code(
            &analyze_ontology_hygiene(&docs, &config),
            "SHADOW-CONNECTOR"
        ),
        Vec::<&Diagnostic>::new()
    );
}

#[test]
fn reports_health_and_unused_pack_deterministically() {
    let mut docs = [
        artifact(
            "business_pack",
            "demo.pack",
            json!({"packId":"demo.pack","artifacts":[]}),
        ),
        object(
            "demo.Record",
            json!({"properties":[{"id":"a","type":{"kind":"boolean"}}]}),
        ),
        artifact("rule", "demo.flow", json!({"ruleId":"demo.flow"})),
        artifact("law", "demo.law", json!({"subject":"demo.Record"})),
    ];
    docs[2].dependencies = [
        ("demo.pack", ArtifactKind::BusinessPack),
        ("demo.law", ArtifactKind::Law),
    ]
    .into_iter()
    .map(|(id, kind)| ArtifactDependency {
        artifact_id: id.into(),
        kind,
        version: None,
        required: true,
    })
    .collect();
    let config = HygieneConfig {
        max_object_fields: 0,
        max_dependency_depth: 1,
        max_coupling: 1,
        ..cell()
    };
    let report = analyze_ontology_hygiene(&docs, &config);
    assert_eq!(by_code(&report, "UNUSED-PACK").len(), 1);
    assert!(report.health.score < 100);
    for kind in [
        HealthFindingKind::GodObject,
        HealthFindingKind::DeepDependencyChain,
        HealthFindingKind::HighCoupling,
    ] {
        assert!(
            report
                .health
                .findings
                .iter()
                .any(|entry| entry.kind == kind)
        );
    }
    docs.reverse();
    assert_eq!(report, analyze_ontology_hygiene(&docs, &config));
    let wire = report.to_json_value();
    assert_eq!(wire["format"], HYGIENE_FORMAT);
    assert_eq!(wire["health"]["artifactCount"], 4);
    let scopes =
        crate::admission_analysis::scope_reports(&docs, &[], &std::collections::BTreeSet::new());
    assert_eq!(
        scopes[0]["checks"]["ontologyHygiene"]["format"],
        HYGIENE_FORMAT
    );
}

#[test]
fn latency_at_250_artifacts() {
    let docs: Vec<_> = (0..250).map(|id| object(&format!("demo.Record{id}"), json!({
        "properties": [{"id":"tenant","type":{"kind":"text"}},{"id":"id","type":{"kind":"text"}},
            {"id":format!("field{id}"),"type":{"kind":"integer"}}]
    }))).collect();
    let config = cell();
    let start = std::time::Instant::now();
    let report = std::hint::black_box(analyze_ontology_hygiene(&docs, &config));
    let elapsed = start.elapsed();
    assert_eq!(report.health.artifact_count, 250);
    assert_eq!(by_code(&report, "DEAD-OBJECT").len(), 250);
    eprintln!("250-artifact ontology hygiene scan: {elapsed:?}");
    let ceiling_ms = if cfg!(debug_assertions) { 250 } else { 10 };
    assert!(
        elapsed < std::time::Duration::from_millis(ceiling_ms),
        "{elapsed:?}"
    );
}
