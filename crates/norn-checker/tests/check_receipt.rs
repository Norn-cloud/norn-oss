#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

//! The checker receipt (completing ): the ZEN Expression type
//! environment reference and the expression checker profile are bound into
//! the receipt beside the resource-limit profile, the artifact-set identity,
//! the checker version, and the findings digest.

use std::collections::BTreeSet;
use std::path::Path;

use norn_checker::entity_scopes::ScopedView;
use norn_checker::receipt::{
    CHECKER_NAME, CHECKER_VERSION, EXPR_PROFILE, RECEIPT_FORMAT, admission_receipt_sha256, codes,
    recover_legacy_admission_receipt,
};
use norn_checker::{
    ArtifactRef, ArtifactSetRef, CheckReceipt, CheckedArtifactSet, DiagnosticsDigest,
    EntityArtifactSetContext, IDENTIFIER_ADMISSION_PROFILE, TenantLayer,
    check_artifact_set_with_flow_source_map, check_artifact_set_with_receipt,
};
use norn_ir::{
    ArtifactEnvelope, ExtensionNamespace, FlowSourceMap, FlowSourceMapArtifactRef,
    FlowSourceMapEdge, FlowSourceMapEdgeKind, FlowSourceMapFlow, FlowSourceMapFormat,
    FlowSourceMapSourceLocation, FlowSourceMapStep, FlowSourceMapStepKind, LimitProfileRef,
    PropertyTypeName, ResourceLimitProfile,
};
use serde_json::{Value, json};

const CATALOG: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/commerce.property-types.entity.json");
const INTERFACE: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/party.interface.entity.json");
const SUPPLIER: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/purchasing-supplier.entity.json");
const SKU: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/retail-sku.entity.json");
const SKU_V1: &str = include_str!("../../../fixtures/ir/retail-sku.entity.json");
const EXTENSION: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/acme-sku.extension.entity.json");
const UNKNOWN_SUPERTYPE: &str = include_str!(
    "../../../fixtures/ir/entity-v2/artifact-set/invalid/unknown-supertype.entity.json"
);
const FUNCTION_NODE_RULE: &str =
    include_str!("../../../fixtures/rule-ir-v2/invalid/function-node.rule.json");
const PURCHASE_ORDER_ENTITY: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/commerce-purchase-order.entity.json");
const REORDER_DECISION_RULE: &str =
    include_str!("../../../fixtures/rule-ir-v2/valid/reorder-decision.rule.json");
const PURCHASE_ORDER_APPROVAL_RULE: &str =
    include_str!("../../../fixtures/rule-ir-v2/valid/purchase-order-approval.rule.json");

const UPDATE_ENV: &str = "NORN_CHECKER_UPDATE_GOLDENS";
const GOLDEN: &str = "tests/golden/check-receipt.retail.json";

/// Pinned content hash of the golden receipt. A change here means the
/// receipt's bytes changed: review the golden diff (a field or meaning change
/// is a new `RECEIPT_FORMAT`).
const RETAIL_RECEIPT_SHA256: &str =
    "e6a99657a0874af298ade5b697194467a03d57db545719f66ecefa79d4e857e5";

fn json_of(source: &str) -> Value {
    serde_json::from_str(source).expect("fixture should parse")
}

fn envelopes(values: &[Value]) -> Vec<ArtifactEnvelope> {
    values
        .iter()
        .cloned()
        .map(|value| serde_json::from_value(value).expect("envelope should decode leniently"))
        .collect()
}

fn registry_layer() -> Vec<Value> {
    [CATALOG, INTERFACE, SUPPLIER, SKU]
        .into_iter()
        .map(json_of)
        .collect()
}

fn check_with(
    artifacts: &[Value],
    base: &[Value],
    registry: &BTreeSet<PropertyTypeName>,
    tenant: Option<TenantLayer<'_>>,
    limits: &ResourceLimitProfile,
) -> CheckedArtifactSet {
    let base = envelopes(base);
    let context = EntityArtifactSetContext {
        registry,
        base: &base,
        tenant,
    };
    check_artifact_set_with_receipt(
        &fixture_sources(&envelopes(artifacts), context.base),
        &context,
        limits,
    )
    .expect("receipt should be issued")
}

fn check(artifacts: &[Value]) -> CheckedArtifactSet {
    check_with(
        artifacts,
        &[],
        &BTreeSet::new(),
        None,
        &ResourceLimitProfile::norn_limits_v1(),
    )
}

fn receipt(artifacts: &[Value]) -> CheckReceipt {
    let checked = check(artifacts);
    assert_eq!(
        checked.diagnostics,
        [],
        "fixture set should be clean: {:?}",
        checked.diagnostics
    );
    checked.receipt
}

fn env_sha(receipt: &CheckReceipt) -> String {
    receipt
        .type_env
        .as_ref()
        .expect("a clean set binds its environment")
        .sha256
        .clone()
}

fn compact(receipt: &CheckReceipt) -> String {
    String::from_utf8(receipt.canonical_json().expect("canonical receipt"))
        .expect("canonical receipt is UTF-8")
}

fn compact_value(value: &Value) -> String {
    String::from_utf8(norn_canonical::canonical_json_of(value).expect("canonical JSON"))
        .expect("canonical JSON is UTF-8")
}

fn flow_source_map(
    flow_id: &str,
    artifact: &ArtifactEnvelope,
    state_ids: Vec<String>,
    decision_row_ids: Vec<String>,
) -> FlowSourceMap {
    let artifact_ref = ArtifactRef::of(artifact).expect("artifact hash");
    FlowSourceMap {
        format: FlowSourceMapFormat::V1,
        flows: vec![FlowSourceMapFlow {
            flow_id: flow_id.to_owned(),
            flow_version: "source-v1".to_owned(),
            source_path: "flows/test.ts".to_owned(),
            artifact_refs: vec![FlowSourceMapArtifactRef {
                artifact_id: artifact_ref.artifact_id,
                version: artifact_ref.version,
                sha256: artifact_ref.sha256,
            }],
            steps: vec![FlowSourceMapStep {
                id: "step-1".to_owned(),
                kind: FlowSourceMapStepKind::Perform,
                at: Some(FlowSourceMapSourceLocation {
                    file: "flows/test.ts".to_owned(),
                    line: 1,
                    column: Some(1),
                }),
                artifact_ids: vec![artifact.artifact_id.clone()],
                state_ids,
                decision_row_ids,
            }],
            edges: Vec::new(),
        }],
    }
}

/// The environment of `artifacts` over `base` as their first definition's
/// consumer sees it: every definition these fixtures hold, in one scope.
fn derive_type_env(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    limits: &ResourceLimitProfile,
) -> Result<norn_expr::ZenTypeEnv, Vec<norn_expr::EnvError>> {
    let registry = BTreeSet::new();
    let consumer = artifacts.first().or_else(|| base.first());
    assert!(consumer.is_some(), "a consumer definition");
    consumer
        .map_or_else(
            || ScopedView::uniform(base, &registry),
            |consumer| ScopedView::of(consumer, artifacts, base, &registry),
        )
        .receipt_env(limits)
}

fn historical_env(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    limits: &ResourceLimitProfile,
) -> norn_expr::TypeEnvRef {
    derive_type_env(artifacts, base, limits)
        .expect("historical definitions")
        .reference_at_version(norn_expr::env::TypeEnvVersion::V1)
        .expect("historical environment")
}

fn as_legacy_receipt(receipt: &CheckReceipt) -> (String, String) {
    let mut value: Value = serde_json::from_str(&compact(receipt)).expect("receipt JSON");
    value["format"] = json!("norn-checker/receipt@1");
    value
        .as_object_mut()
        .expect("receipt object")
        .remove("identifierProfile");
    let body = compact_value(&value);
    let digest = admission_receipt_sha256(&body).expect("legacy receipt hash");
    (body, digest)
}

fn empty_diagnostics_for(checker_version: &str) -> DiagnosticsDigest {
    let mut value = norn_checker::diagnostics_to_json(&[]);
    value["checkerVersion"] = json!(checker_version);
    let bytes = norn_canonical::canonical_json_of(&value).expect("canonical diagnostics");
    DiagnosticsDigest {
        count: 0,
        errors: 0,
        sha256: norn_canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes),
    }
}

fn diagnostics_for_version(
    diagnostics: &[norn_checker::Diagnostic],
    checker_version: &str,
) -> DiagnosticsDigest {
    let errors = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == norn_ir::DiagnosticSeverity::Error)
        .count();
    let mut value = norn_checker::diagnostics_to_json(diagnostics);
    value["checkerVersion"] = json!(checker_version);
    let bytes = norn_canonical::canonical_json_of(&value).expect("canonical diagnostics");
    DiagnosticsDigest {
        count: u64::try_from(diagnostics.len()).expect("diagnostic count fits u64"),
        errors: u64::try_from(errors).expect("error count fits u64"),
        sha256: norn_canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes),
    }
}

fn pretty(bytes: &[u8]) -> String {
    let value: Value = serde_json::from_slice(bytes).expect("canonical JSON");
    let mut text = serde_json::to_string_pretty(&value).expect("pretty JSON");
    text.push('\n');
    text
}

#[test]
fn retail_receipt_matches_golden_and_pins_env_and_profiles() {
    let values = registry_layer();
    let artifacts = envelopes(&values);
    let limits = ResourceLimitProfile::norn_limits_v1();
    let mut receipt = receipt(&values);
    assert_eq!(receipt.type_env.as_ref().unwrap().version, 3);
    receipt.type_env = Some(
        derive_type_env(&artifacts, &[], &limits)
            .unwrap()
            .reference_at_version(norn_expr::env::TypeEnvVersion::V1)
            .unwrap(),
    );
    let stored = compact(&receipt);
    let hash = receipt.content_sha256().unwrap();
    assert_eq!(
        recover_legacy_admission_receipt(&hash, &artifacts, &[], &limits)
            .expect("historical hash-only receipt recovery"),
        stored
    );
    verify_admission_receipt(&stored, &hash, &artifacts, &[], &limits)
        .expect("historical /1 receipt verifies");
    let mut relabelled: Value = serde_json::from_str(&stored).unwrap();
    relabelled["typeEnv"]["version"] = json!(2);
    let relabelled = compact_value(&relabelled);
    let hash = admission_receipt_sha256(&relabelled).unwrap();
    assert!(verify_admission_receipt(&relabelled, &hash, &artifacts, &[], &limits).is_err());
    let actual = pretty(&receipt.canonical_json().expect("canonical"));
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(GOLDEN);
    if std::env::var_os(UPDATE_ENV).is_some() {
        std::fs::create_dir_all(path.parent().expect("golden directory"))
            .expect("golden directory should be creatable");
        std::fs::write(&path, &actual).expect("write golden");
    }
    let expected = std::fs::read_to_string(&path).expect("read golden");
    assert_eq!(
        actual, expected,
        "{GOLDEN} is stale; regenerate with `{UPDATE_ENV}=1 cargo test -p norn-checker --test suites check_receipt::`"
    );
    assert_eq!(
        receipt.content_sha256().expect("hash"),
        RETAIL_RECEIPT_SHA256,
        "receipt bytes changed: review the golden and re-pin"
    );

    let value: Value = serde_json::from_str(&expected).expect("golden JSON");
    assert_eq!(value["format"], RECEIPT_FORMAT);
    assert_eq!(
        value["checker"],
        json!({ "name": CHECKER_NAME, "version": CHECKER_VERSION })
    );
    assert_eq!(value["exprProfile"], "norn-zen/7");
    assert_eq!(value["identifierProfile"], IDENTIFIER_ADMISSION_PROFILE);
    assert_eq!(EXPR_PROFILE, norn_expr::check::CHECKER_PROFILE);
    assert_eq!(value["typeEnv"]["id"], norn_expr::TYPE_ENV_ID);
    assert_eq!(value["typeEnv"]["version"], 1);
    assert_eq!(value["admitted"], true);
    assert_eq!(value["diagnostics"]["count"], 0);
    assert_eq!(
        value["artifactSet"]["artifacts"].as_array().map(Vec::len),
        Some(4)
    );
    assert_eq!(receipt.limit_profile, LimitProfileRef::norn_limits_v1());
}

#[test]
fn flow_source_map_is_checked_bound_and_retained_with_receipt_v3() {
    let values = [
        json_of(PURCHASE_ORDER_ENTITY),
        json_of(PURCHASE_ORDER_APPROVAL_RULE),
    ];
    let artifacts = envelopes(&values);
    let map = flow_source_map(
        "purchase-order.approval",
        &artifacts[0],
        vec!["draft".to_owned()],
        Vec::new(),
    );
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let limits = ResourceLimitProfile::norn_limits_v1();
    let checked = check_artifact_set_with_flow_source_map(
        &fixture_sources(&artifacts, context.base),
        &context,
        &limits,
        Some(&map),
    )
    .expect("receipt should be issued");
    assert!(checked.receipt.admitted, "{:?}", checked.diagnostics);
    let stored = compact(&checked.receipt);
    let receipt_json: Value = serde_json::from_str(&stored).expect("receipt JSON");
    assert_eq!(receipt_json["format"], "norn-checker/receipt@3");
    assert_eq!(
        receipt_json["flowSourceMap"],
        serde_json::to_value(&map).expect("typed map serializes")
    );
    let receipt_hash = checked.receipt.content_sha256().expect("receipt hash");
    let verified = verify_admission_receipt(&stored, &receipt_hash, &artifacts, &[], &limits)
        .expect("sidecar-bearing receipt verifies");
    assert_eq!(verified.flow_source_map(), Some(&map));
    let retained = norn_checker::check_artifact_set_with_verified_receipt(
        &fixture_sources(&artifacts, context.base),
        &context,
        &limits,
        &verified,
    )
    .expect("retained definitions re-admit");
    assert_eq!(
        retained.receipt.canonical_json().expect("receipt"),
        checked.receipt.canonical_json().expect("receipt")
    );

    let mut stale = map;
    stale.flows[0].artifact_refs[0].sha256 = "0".repeat(64);
    let refused = check_artifact_set_with_flow_source_map(
        &fixture_sources(&artifacts, context.base),
        &context,
        &limits,
        Some(&stale),
    )
    .expect("stale map is a checker finding");
    assert!(!refused.receipt.admitted);
    assert!(refused.diagnostics.iter().any(|finding| {
        finding.code.as_str() == norn_checker::flow_source_map::codes::STALE_ARTIFACT
    }));

    let mut tampered: Value = serde_json::from_str(&stored).expect("receipt JSON");
    tampered["flowSourceMap"]["flows"][0]["artifactRefs"][0]["sha256"] = json!("0".repeat(64));
    let tampered_body = compact_value(&tampered);
    let tampered_hash = admission_receipt_sha256(&tampered_body).expect("updated receipt hash");
    assert!(matches!(
        verify_admission_receipt(&tampered_body, &tampered_hash, &artifacts, &[], &limits),
        Err(norn_checker::ReceiptError::InvalidStoredReceipt { .. })
    ));
}

#[test]
fn flow_source_map_checks_rule_rows_and_graph_references() {
    let rule_value = json_of(REORDER_DECISION_RULE);
    let rule = norn_checker::decode_artifact_json(&rule_value).expect("rule fixture decodes");
    let map = flow_source_map(
        "retail.reorder",
        &rule,
        Vec::new(),
        vec!["large".to_owned()],
    );
    assert_eq!(
        norn_checker::validate_flow_source_map(&map, std::slice::from_ref(&rule), &[]),
        []
    );

    let mut invalid = map;
    invalid.flows[0].steps[0].decision_row_ids = vec!["missing-row".to_owned()];
    invalid.flows[0].edges.push(FlowSourceMapEdge {
        from: "step-1".to_owned(),
        to: "missing-step".to_owned(),
        kind: FlowSourceMapEdgeKind::Next,
        label: None,
    });
    let findings =
        norn_checker::validate_flow_source_map(&invalid, std::slice::from_ref(&rule), &[]);
    assert!(findings.iter().any(|finding| {
        finding.code.as_str() == norn_checker::flow_source_map::codes::MISSING_DECISION_ROW
    }));
    assert!(findings.iter().any(|finding| {
        finding.code.as_str() == norn_checker::flow_source_map::codes::INVALID_EDGE
    }));

    let entity = norn_checker::decode_artifact_json(&json_of(PURCHASE_ORDER_ENTITY))
        .expect("entity fixture decodes");
    let invalid_state = flow_source_map(
        "purchase-order.approval",
        &entity,
        vec!["missing-state".to_owned()],
        Vec::new(),
    );
    let findings =
        norn_checker::validate_flow_source_map(&invalid_state, std::slice::from_ref(&entity), &[]);
    assert!(findings.iter().any(|finding| {
        finding.code.as_str() == norn_checker::flow_source_map::codes::MISSING_STATE
    }));
}

#[test]
fn three_step_containment_admits_exactly_forests() {
    use norn_checker::flow_source_map::codes::INVALID_EDGE;

    let rule = norn_checker::decode_artifact_json(&json_of(REORDER_DECISION_RULE)).expect("rule");
    let mut map = flow_source_map("retail.reorder", &rule, Vec::new(), vec!["large".into()]);
    let flow = &mut map.flows[0];
    let first = flow.steps[0].clone();
    let ids = ["step-1", "step-2", "step-3"];
    flow.steps = ids
        .iter()
        .map(|id| FlowSourceMapStep {
            id: (*id).into(),
            ..first.clone()
        })
        .collect();

    for mask in 0..(1 << 9) {
        let edges =
            |from: usize, to: usize| mask & (1 << (from.saturating_mul(3).saturating_add(to))) != 0;
        map.flows[0].edges = (0..3)
            .flat_map(|from| {
                (0..3)
                    .filter(move |&to| edges(from, to))
                    .map(move |to| FlowSourceMapEdge {
                        from: ids[from].into(),
                        to: ids[to].into(),
                        kind: FlowSourceMapEdgeKind::Contains,
                        label: Some("body".into()),
                    })
            })
            .collect();

        let multiple_parents = (0..3).any(|to| (0..3).filter(|&from| edges(from, to)).count() > 1);
        // Every cycle on three vertices has a simple witness of length 1, 2, or 3.
        let cycle = (0..3).any(|a| {
            edges(a, a)
                || (0..3).any(|b| {
                    edges(a, b) && (edges(b, a) || (0..3).any(|c| edges(b, c) && edges(c, a)))
                })
        });
        let found = norn_checker::validate_flow_source_map(&map, std::slice::from_ref(&rule), &[]);
        if multiple_parents {
            assert!(
                found
                    .iter()
                    .any(|d| d.code == INVALID_EDGE && d.message.contains("only one")),
                "{mask}: {found:?}"
            );
        } else if cycle {
            assert!(
                found
                    .iter()
                    .any(|d| d.code == INVALID_EDGE && d.message.contains("cycle")),
                "{mask}: {found:?}"
            );
        } else {
            assert_eq!(found, [], "{mask}");
        }
    }
}

#[test]
fn bound_env_is_the_derived_environment_of_the_set() {
    let artifacts = registry_layer();
    let receipt = receipt(&artifacts);
    let limits = ResourceLimitProfile::norn_limits_v1();
    let env = derive_type_env(&envelopes(&artifacts), &[], &limits).expect("environment");
    assert_eq!(receipt.type_env, Some(env.reference().expect("hash")));
    // Only `actor` is bound at the set level; sites bind `self`/`input`.
    assert_eq!(
        env.variables()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [norn_expr::ACTOR_VARIABLE]
    );
}

#[test]
fn receipt_hashes_bind_definition_edits_and_ignore_artifact_order() {
    let source = registry_layer();
    let original = receipt(&source);
    let mut edits = Vec::new();

    let mut added = source.clone();
    added[3]["payload"]["objectType"]["properties"]
        .as_array_mut()
        .expect("properties")
        .push(crate::ir_fixture::primitive_property(
            "reorder_point",
            "integer",
        ));
    edits.push(("added property", true, added));

    for (label, types_env, artifact, member, value) in [
        (
            "property type",
            true,
            3,
            "/objectType/properties/1",
            crate::ir_fixture::primitive_property("title", "integer"),
        ),
        (
            "link cardinality",
            true,
            3,
            "/objectType/links/0/cardinality/to",
            json!("many"),
        ),
        (
            "description",
            false,
            3,
            "/objectType/description",
            json!("Reworded."),
        ),
    ] {
        let mut edited = source.clone();
        *edited[artifact]["payload"]
            .pointer_mut(member)
            .expect("fixture member") = value;
        edits.push((label, types_env, edited));
    }

    let mut catalog = source.clone();
    catalog[0]["payload"]["propertyTypes"][0]["type"] = json!({"kind": "integer"});
    catalog[0]["payload"]["propertyTypes"][0]["constraints"] = json!({});
    edits.push(("catalog type", true, catalog));

    for (label, types_env, mut changed) in edits {
        let actual = receipt(&changed);
        assert_eq!(env_sha(&actual) != env_sha(&original), types_env, "{label}");
        assert_ne!(
            actual.artifact_set.sha256, original.artifact_set.sha256,
            "{label}"
        );
        assert_ne!(
            actual.content_sha256().expect("hash"),
            original.content_sha256().expect("hash"),
            "{label}"
        );
        changed.reverse();
        assert_eq!(receipt(&changed), actual, "{label} reordered");
    }

    let mut reversed = source;
    reversed.reverse();
    assert_eq!(receipt(&reversed), original);
}

#[test]
fn limit_profile_is_bound_and_sets_the_env_link_depth() {
    let mut limits = ResourceLimitProfile::norn_limits_v1();
    limits.version = 2;
    limits.slice.max_relation_depth = 1;
    let checked = check_with(&registry_layer(), &[], &BTreeSet::new(), None, &limits);
    let original = receipt(&registry_layer());
    assert_eq!(
        checked.receipt.limit_profile,
        limits.reference().expect("hash")
    );
    assert_ne!(checked.receipt.limit_profile, original.limit_profile);
    assert_ne!(env_sha(&checked.receipt), env_sha(&original));
}

#[test]
fn tenant_layer_env_includes_the_base_and_its_extension() {
    let namespace = ExtensionNamespace("acme".to_owned());
    let tenant = TenantLayer {
        tenant_id: "tenant_acme",
        namespace: &namespace,
    };
    let base = registry_layer();
    let checked = check_with(
        &[json_of(EXTENSION)],
        &base,
        &BTreeSet::new(),
        Some(tenant),
        &ResourceLimitProfile::norn_limits_v1(),
    );
    assert_eq!(checked.diagnostics, [], "{:?}", checked.diagnostics);
    assert!(checked.receipt.admitted);
    assert_eq!(checked.receipt.artifact_set.artifacts.len(), 1);
    assert_eq!(checked.receipt.artifact_set.base.len(), 4);
    // The extension's members are part of the environment.
    assert_ne!(
        env_sha(&checked.receipt),
        env_sha(&receipt(&registry_layer()))
    );
}

#[test]
fn a_set_with_errors_binds_no_env_and_is_not_admitted() {
    let mut artifacts = registry_layer();
    artifacts.push(json_of(UNKNOWN_SUPERTYPE));
    let checked = check(&artifacts);
    assert_ne!(checked.diagnostics, []);
    let receipt = checked.receipt;
    assert!(!receipt.admitted);
    assert_eq!(receipt.type_env, None);
    assert_eq!(
        receipt.diagnostics.count,
        u64::try_from(checked.diagnostics.len()).expect("count")
    );
    assert!(receipt.diagnostics.errors > 0);
    let value: Value =
        serde_json::from_slice(&receipt.canonical_json().expect("canonical")).expect("JSON");
    assert!(value.get("typeEnv").is_none());
    assert_eq!(value["admitted"], false);
}

#[test]
fn a_clean_set_whose_env_cannot_be_derived_is_rejected() {
    // `core.label` is a registry value type the checker knows only by name:
    // the model check resolves the `ref`, the environment cannot type it.
    let registry: BTreeSet<PropertyTypeName> = [PropertyTypeName("core.label".to_owned())].into();
    let mut artifacts = registry_layer();
    artifacts[3]["payload"]["objectType"]["properties"][1] =
        json!({ "id": "title", "type": { "kind": "ref", "name": "core.label" } });
    let checked = check_with(
        &artifacts,
        &[],
        &registry,
        None,
        &ResourceLimitProfile::norn_limits_v1(),
    );
    let codes_found: Vec<&str> = checked
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_str())
        .collect();
    assert_eq!(codes_found, [codes::ENVIRONMENT_UNDERIVABLE]);
    assert!(!checked.receipt.admitted);
    assert_eq!(checked.receipt.type_env, None);
}

#[test]
fn stored_receipts_verify_integrity_bindings_and_known_profiles() {
    let artifacts = registry_layer();
    let stored_envelopes = envelopes(&artifacts);
    let limits = ResourceLimitProfile::norn_limits_v1();
    let current = receipt(&artifacts);
    let stored = compact(&current);
    let sha256 = current.content_sha256().expect("receipt hash");

    let version = verify_admission_receipt(&stored, &sha256, &stored_envelopes, &[], &limits)
        .expect("current receipt should verify");
    assert_eq!(version.checker_version(), CHECKER_VERSION);
    assert_eq!(version.expr_profile(), EXPR_PROFILE);
    assert_eq!(version.receipt_format(), RECEIPT_FORMAT);
    assert_eq!(version.identifier_profile(), IDENTIFIER_ADMISSION_PROFILE);
    assert_eq!(
        admission_receipt_sha256(&stored).expect("stored hash"),
        sha256
    );

    for profile in ["norn-zen/3", "norn-zen/4", "norn-zen/5"] {
        let mut historical = current.clone();
        historical.type_env = Some(historical_env(&stored_envelopes, &[], &limits));
        historical.checker_version = "0.1.0".to_owned();
        historical.expr_profile = profile.to_owned();
        historical.diagnostics = empty_diagnostics_for("0.1.0");
        let (historical_body, historical_hash) = as_legacy_receipt(&historical);
        let recovered =
            recover_legacy_admission_receipt(&historical_hash, &stored_envelopes, &[], &limits)
                .expect("known hash-only receipt should recover");
        assert_eq!(recovered, historical_body, "{profile}");
        let verified = verify_admission_receipt(
            &recovered,
            &historical_hash,
            &stored_envelopes,
            &[],
            &limits,
        )
        .expect("known historical receipt should verify");
        assert_eq!(verified.checker_version(), "0.1.0");
        assert_eq!(verified.expr_profile(), profile);
        assert_eq!(verified.receipt_format(), "norn-checker/receipt@1");
        assert_eq!(verified.identifier_profile(), "norn-identifiers/legacy");
    }
}

#[test]
fn stored_receipts_refuse_tampering_unknown_profiles_and_definition_drift() {
    let artifacts = registry_layer();
    let stored_envelopes = envelopes(&artifacts);
    let limits = ResourceLimitProfile::norn_limits_v1();
    let current = receipt(&artifacts);
    let stored = compact(&current);
    let sha256 = current.content_sha256().expect("receipt hash");

    let mut tampered: Value = serde_json::from_str(&stored).expect("receipt JSON");
    tampered["checker"]["version"] = json!("0.1.0");
    tampered["exprProfile"] = json!("norn-zen/5");
    let tampered = compact_value(&tampered);
    assert!(matches!(
        verify_admission_receipt(&tampered, &sha256, &stored_envelopes, &[], &limits),
        Err(norn_checker::ReceiptError::ReceiptHashMismatch { .. })
    ));

    let mut unknown = current;
    unknown.expr_profile = "norn-zen/99".to_owned();
    let unknown_body = compact(&unknown);
    let unknown_hash = unknown.content_sha256().expect("unknown hash");
    assert!(matches!(
        verify_admission_receipt(
            &unknown_body,
            &unknown_hash,
            &stored_envelopes,
            &[],
            &limits
        ),
        Err(norn_checker::ReceiptError::UnsupportedReceiptVersion { .. })
    ));

    let mut changed = artifacts;
    changed[3]["payload"]["objectType"]["description"] = json!("Definition drift.");
    let changed = envelopes(&changed);
    assert!(matches!(
        verify_admission_receipt(&stored, &sha256, &changed, &[], &limits),
        Err(norn_checker::ReceiptError::InvalidStoredReceipt { .. })
    ));
}

#[test]
fn historical_receipt_verification_does_not_rerun_current_admission() {
    let candidate_values = [json_of(FUNCTION_NODE_RULE)];
    let base_values = registry_layer();
    let candidate_envelopes = envelopes(&candidate_values);
    let base_envelopes = envelopes(&base_values);
    let limits = ResourceLimitProfile::norn_limits_v1();
    let registry = BTreeSet::new();
    let current_check = check_with(&candidate_values, &base_values, &registry, None, &limits);
    assert!(
        current_check.receipt.diagnostics.errors > 0,
        "fixture must be rejected by current admission"
    );

    // This body stands in for an older admitted receipt already authenticated
    // by the cell's stored digest. Verification checks its integrity and
    // bindings; it must not use the current checker's refusal as a reason to
    // reinterpret that historical attestation.
    assert!(
        !candidate_envelopes.is_empty(),
        "fixture must carry a candidate envelope"
    );
    let type_env = derive_type_env(&candidate_envelopes, &base_envelopes, &limits)
        .expect("the entity base still supplies its type environment")
        .reference_at_version(norn_expr::env::TypeEnvVersion::V1)
        .expect("environment hash");
    let historical = CheckReceipt {
        checker: CHECKER_NAME.to_owned(),
        checker_version: "0.1.0".to_owned(),
        artifact_set: ArtifactSetRef::of_legacy(&candidate_envelopes, &base_envelopes)
            .expect("artifact set hash"),
        limit_profile: limits.reference().expect("limit hash"),
        expr_profile: "norn-zen/4".to_owned(),
        identifier_profile: "norn-identifiers/legacy".to_owned(),
        type_env: Some(type_env),
        diagnostics: empty_diagnostics_for("0.1.0"),
        admitted: true,
        flow_source_map: None,
        law_enrollment: Vec::new(),
    };
    let mut historical_value: Value =
        serde_json::from_slice(&historical.canonical_json().expect("canonical receipt"))
            .expect("historical receipt JSON");
    historical_value["format"] = json!("norn-checker/receipt@1");
    historical_value
        .as_object_mut()
        .expect("receipt object")
        .remove("identifierProfile");
    let stored = compact_value(&historical_value);
    let digest = admission_receipt_sha256(&stored).expect("receipt hash");
    let recovered =
        recover_legacy_admission_receipt(&digest, &candidate_envelopes, &base_envelopes, &limits)
            .expect("hash-only historical receipt should recover without re-admission");
    assert_eq!(recovered, stored);
    let verified = verify_admission_receipt(
        &stored,
        &digest,
        &candidate_envelopes,
        &base_envelopes,
        &limits,
    )
    .expect("stored historical receipt should be verified without re-admission");
    assert_eq!(verified.expr_profile(), "norn-zen/4");
}

#[test]
fn retained_warning_evidence_verifies_but_unreconstructable_legacy_hash_is_refused() {
    let candidate_values = [json_of(SKU_V1)];
    let base_values = [json_of(CATALOG), json_of(INTERFACE)];
    let limits = ResourceLimitProfile::norn_limits_v1();
    let checked = check_with(
        &candidate_values,
        &base_values,
        &BTreeSet::new(),
        None,
        &limits,
    );
    assert!(checked.receipt.admitted);
    assert_eq!(checked.receipt.diagnostics.errors, 0);
    let artifacts = envelopes(&candidate_values);
    let base = envelopes(&base_values);
    let warning = norn_checker::entity_v1_deprecation(&artifacts[0])
        .expect("v1 deprecation is a registered advisory finding");

    let mut historical = checked.receipt;
    historical.type_env = Some(historical_env(&artifacts, &base, &limits));
    historical.checker_version = "0.1.0".to_owned();
    historical.expr_profile = "norn-zen/4".to_owned();
    historical.diagnostics =
        diagnostics_for_version(&[norn_checker::Diagnostic::from_legacy(warning)], "0.1.0");
    let (historical_body, digest) = as_legacy_receipt(&historical);
    verify_admission_receipt(&historical_body, &digest, &artifacts, &base, &limits)
        .expect("retained warning digest is integrity evidence independent of current findings");
    // Artifact-set admission does not emit the BAC deprecation warning. A
    // hash alone cannot recover that historical finding, so it fails closed.
    assert!(recover_legacy_admission_receipt(&digest, &artifacts, &base, &limits).is_err());
}

fn inherited_pack_base() -> Vec<Value> {
    let mut base: Vec<Value> =
        serde_json::from_str(include_str!("../../../fixtures/law-ir/entities.json"))
            .expect("entities");
    let laws: Vec<Value> =
        serde_json::from_str(include_str!("../../../fixtures/law-ir/laws.json")).expect("laws");
    let mut pack = json_of(include_str!(
        "../../../fixtures/ir/retail-core.business_pack.json"
    ));
    pack["artifactId"] = json!("erpnext.pack.core");
    pack["namespace"] = json!("erpnext");
    pack["payload"]["packId"] = json!("erpnext.pack.core");
    pack["payload"]["artifacts"] = Value::Array(
        laws.iter()
            .map(|law| {
                json!({
                    "artifactId":law["artifactId"], "version":law["version"], "kind":"law"
                })
            })
            .collect(),
    );
    base.extend(laws);
    base.push(pack);
    base
}

#[test]
fn inherited_law_enrollment_binds_pack_digest_and_stable_member() {
    let mut base = inherited_pack_base();
    assert!(
        check(&base).receipt.admitted,
        "fixture must be admitted: {:?}",
        check(&base).diagnostics
    );
    let checked = check_with(
        &[],
        &base,
        &BTreeSet::new(),
        None,
        &ResourceLimitProfile::norn_limits_v1(),
    );
    assert!(checked.receipt.admitted);
    let receipt = checked.receipt;
    assert_ne!(receipt.law_enrollment, []);
    for enrollment in &receipt.law_enrollment {
        let origin = &enrollment.inherited_from;
        let law = base
            .iter()
            .find(|law| law["artifactId"] == origin.artifact_id)
            .expect("law");
        assert_eq!(
            origin.law_id,
            law["payload"]["id"].as_str().expect("member id")
        );
        assert_eq!(
            origin.artifact_digest,
            ArtifactRef::of(&envelopes(std::slice::from_ref(law))[0])
                .expect("identity")
                .sha256
        );
        assert_eq!(
            enrollment.description(),
            format!(
                "inherited from law {} of pack erpnext.pack.core version 0.1.0",
                origin.law_id
            )
        );
    }
    let stored = String::from_utf8(receipt.canonical_json().expect("receipt")).expect("UTF8");
    let hash = receipt.content_sha256().expect("hash");
    let mut value: Value = serde_json::from_str(&stored).expect("JSON");
    assert_eq!(value["format"], "norn-checker/receipt@4");
    assert_eq!(
        value["lawEnrollment"][0],
        receipt.law_enrollment[0].to_json_value()
    );
    verify_admission_receipt(
        &stored,
        &hash,
        &[],
        &envelopes(&base),
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .expect("bound receipt");
    value["lawEnrollment"][0]["inherited_from"]["law_id"] = json!("forged.member");
    let forged = String::from_utf8(norn_canonical::canonical_json_of(&value).expect("canonical"))
        .expect("UTF8");
    let forged_hash = admission_receipt_sha256(&forged).expect("recomputed hash");
    assert!(
        verify_admission_receipt(
            &forged,
            &forged_hash,
            &[],
            &envelopes(&base),
            &ResourceLimitProfile::norn_limits_v1()
        )
        .is_err()
    );
    base.reverse();
    assert_eq!(
        check_with(
            &[],
            &base,
            &BTreeSet::new(),
            None,
            &ResourceLimitProfile::norn_limits_v1()
        )
        .receipt
        .law_enrollment,
        receipt.law_enrollment
    );
}

#[test]
fn candidate_pack_laws_are_not_labeled_as_inherited() {
    let checked = check(&inherited_pack_base());
    assert!(checked.receipt.admitted, "{:?}", checked.diagnostics);
    let receipt = checked.receipt;
    assert!(receipt.admitted);
    assert_eq!(receipt.law_enrollment, []);
    let value: Value =
        serde_json::from_slice(&receipt.canonical_json().expect("receipt")).expect("JSON");
    assert_eq!(value["format"], RECEIPT_FORMAT);
    assert!(value.get("lawEnrollment").is_none());
}

#[test]
fn unresolved_pack_members_preserve_admission_and_legacy_recovery() {
    let limits = ResourceLimitProfile::norn_limits_v1();
    let registry = BTreeSet::new();
    let enrolled = check_with(&[], &inherited_pack_base(), &registry, None, &limits)
        .receipt
        .law_enrollment;
    for missing_version in [false, true] {
        let mut base = inherited_pack_base();
        let members = base.last_mut().expect("pack")["payload"]["artifacts"]
            .as_array_mut()
            .expect("members");
        if missing_version {
            for member in members {
                member["version"] = json!("999.0.0");
            }
        } else {
            members.push(json!({"artifactId":"missing.law", "version":"0.1.0", "kind":"law"}));
        }
        let checked = check_with(&[], &base, &registry, None, &limits);
        assert!(checked.receipt.admitted);
        if !missing_version {
            assert_eq!(checked.receipt.law_enrollment, enrolled);
            continue;
        }
        assert_eq!(checked.receipt.law_enrollment, []);
        let mut historical = checked.receipt;
        historical.type_env = Some(historical_env(&[], &envelopes(&base), &limits));
        historical.checker_version = "0.1.0".to_owned();
        historical.expr_profile = "norn-zen/4".to_owned();
        historical.diagnostics = empty_diagnostics_for("0.1.0");
        let (body, digest) = as_legacy_receipt(&historical);
        assert_eq!(
            recover_legacy_admission_receipt(&digest, &[], &envelopes(&base), &limits)
                .expect("unresolved pack must not interrupt historical templates"),
            body
        );
    }
}

fn fixture_sources(
    artifacts: &[norn_ir::ArtifactEnvelope],
    base: &[norn_ir::ArtifactEnvelope],
) -> norn_checker::receipt::ReceiptSources {
    let candidates = norn_ir::runtime::encode(artifacts).expect("receipt fixture");
    let base = norn_ir::runtime::encode(base).expect("receipt fixture");
    norn_checker::ReceiptSources::new(
        candidates.as_array().expect("receipt fixture"),
        base.as_array().expect("receipt fixture"),
    )
    .expect("receipt fixture")
}

fn verify_admission_receipt(
    stored: &str,
    hash: &str,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    limits: &ResourceLimitProfile,
) -> Result<norn_checker::ReceiptVersion, norn_checker::ReceiptError> {
    let candidates = norn_ir::runtime::encode(artifacts)
        .map_err(|detail| norn_checker::ReceiptError::InvalidStoredReceipt { detail })?;
    let installed = norn_ir::runtime::encode(base)
        .map_err(|detail| norn_checker::ReceiptError::InvalidStoredReceipt { detail })?;
    norn_checker::receipt::verify_admission_receipt_sources(
        stored,
        hash,
        candidates.as_array().expect("receipt fixture"),
        installed.as_array().expect("receipt fixture"),
        limits,
    )
}

#[test]
fn val_env_action_json_leaf_and_exact_refinement_share_the_action_dialect() {
    let mut action: Value = serde_json::from_str(include_str!(
        "../../../fixtures/ir/commerce-sales-order-submit-invoice.action.json"
    ))
    .expect("action fixture");
    action["payload"]["inputSchema"] = json!({"type":"object","properties":{
        "payload":{"type":["null","boolean","number","string","array","object"]},
        "amount":{"type":"number","nornType":{"kind":"decimal","scale":2}}
    },"required":["payload","amount"],"additionalProperties":false});
    let artifacts = envelopes(&[action]);
    let env = derive_type_env(&artifacts, &[], &ResourceLimitProfile::norn_limits_v1())
        .expect("action dialect binds both leaves");
    assert!(
        env.records()
            .keys()
            .any(|name| name.ends_with("inputSchema"))
    );
    env.reference().expect("env/2 pin");
}

/// DIAG-HISTORY-1: transport projections cannot rehash historical receipt diagnostics.
#[test]
fn pre_diagnostic_v2_receipt_still_verifies() {
    let stored = compact_value(&json_of(include_str!("golden/check-receipt.retail.json")));
    assert_eq!(
        admission_receipt_sha256(&stored).expect("historical receipt hash"),
        RETAIL_RECEIPT_SHA256
    );
    norn_checker::receipt::verify_admission_receipt(
        &stored,
        RETAIL_RECEIPT_SHA256,
        &envelopes(&registry_layer()),
        &[],
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .expect("pre-change receipt remains valid without rewriting diagnostic bytes");
}

#[test]
fn historic_zen6_receipt_remains_verifiable_under_zen7() {
    let mut legacy = json_of(include_str!("golden/check-receipt.retail.json"));
    legacy["exprProfile"] = json!("norn-zen/6");
    let stored = compact_value(&legacy);
    let digest = admission_receipt_sha256(&stored).expect("zen6 receipt hash");
    let verified = verify_admission_receipt(
        &stored,
        &digest,
        &envelopes(&registry_layer()),
        &[],
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .expect("historical (0.2.0, norn-zen/6) receipt remains valid under norn-zen/7");
    assert_eq!(verified.expr_profile(), "norn-zen/6");
}

#[test]
fn ring0_refuses_widget_artifacts_without_ui_checker() {
    let valid_widget_json = json_of(include_str!(
        "../../../fixtures/ir/retail-replenishment.widget.json"
    ));
    let mut malformed_widget_json = valid_widget_json.clone();
    malformed_widget_json["payload"]["widgetVersion"] = json!("9.9");

    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let limits = ResourceLimitProfile::norn_limits_v1();

    for widget_json in [valid_widget_json, malformed_widget_json] {
        let widget_env: ArtifactEnvelope =
            serde_json::from_value(widget_json.clone()).expect("widget envelope decodes");
        let raw_widget = norn_ir::RuntimeValue::from_json_text(
            serde_json::to_string(&widget_json).expect("widget serializes"),
        )
        .expect("raw widget");
        let sources =
            norn_checker::ReceiptSources::new(&[raw_widget], &[]).expect("receipt sources");

        let legacy_err = norn_checker::validate_artifact(&widget_env)
            .expect_err("Ring-0 validate_artifact must refuse widget artifacts");
        assert!(
            legacy_err
                .iter()
                .any(|d| d.code == norn_checker::codes::WIDGET_RING1_REQUIRED)
        );

        let artifact_findings = norn_checker::check_artifact(&widget_env);
        assert!(artifact_findings.iter().any(|d| {
            d.is_error() && d.code.as_str() == norn_checker::codes::WIDGET_RING1_REQUIRED
        }));

        let json_findings = norn_checker::check_artifact_json(&widget_json);
        assert!(json_findings.iter().any(|d| {
            d.is_error() && d.code.as_str() == norn_checker::codes::WIDGET_RING1_REQUIRED
        }));

        let set_findings =
            norn_checker::check_artifact_set(std::slice::from_ref(&widget_env), &context);
        assert!(set_findings.iter().any(|d| {
            d.is_error() && d.code.as_str() == norn_checker::codes::WIDGET_RING1_REQUIRED
        }));

        let receipt =
            check_artifact_set_with_receipt(&sources, &context, &limits).expect("receipt builds");
        assert!(
            !receipt.receipt.admitted,
            "Ring-0 check_artifact_set_with_receipt must never admit an unchecked widget"
        );
        assert!(receipt.diagnostics.iter().any(|d| {
            d.is_error() && d.code.as_str() == norn_checker::codes::WIDGET_RING1_REQUIRED
        }));

        let fsm_receipt =
            check_artifact_set_with_flow_source_map(&sources, &context, &limits, None)
                .expect("receipt builds");
        assert!(!fsm_receipt.receipt.admitted);

        let explain_err = norn_checker::explain::explain(
            std::slice::from_ref(&widget_env),
            &context,
            norn_ir::explain::ExplainKind::Concept,
            "anything",
        )
        .expect_err("Ring-0 explain must refuse widget artifacts");
        assert!(explain_err.iter().any(|d| {
            d.is_error() && d.code.as_str() == norn_checker::codes::WIDGET_RING1_REQUIRED
        }));
    }
}
