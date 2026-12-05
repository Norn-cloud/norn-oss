#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

//! `EntityIR` v2 definition forms (interface, extension, property type
//! catalog) and the artifact-set check that runs `check_entity_model` over
//! `entity` artifacts.

use std::collections::BTreeSet;

use norn_checker::entity_artifacts::codes::LAYER_SCOPE_MISMATCH;
use norn_checker::object_types::codes as object_codes;
use norn_checker::{
    EntityArtifactSetContext, TenantLayer, check_artifact, check_artifact_set_entity_model,
    check_entity_artifacts, validate_artifact,
};
use norn_ir::{ArtifactEnvelope, ExtensionNamespace, PropertyTypeName};
use serde_json::{Value, json};

const CATALOG: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/commerce.property-types.entity.json");
const INTERFACE: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/party.interface.entity.json");
const SUPPLIER: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/purchasing-supplier.entity.json");
const SKU: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/retail-sku.entity.json");
const EXTENSION: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/acme-sku.extension.entity.json");
const ENTITY: &str = "entity.validation.invalid_payload";

fn json_of(source: &str) -> Value {
    serde_json::from_str(source).expect("fixture should parse")
}

fn envelope(value: Value) -> ArtifactEnvelope {
    serde_json::from_value(value).expect("envelope should decode leniently")
}

fn registry_layer() -> Vec<Value> {
    [CATALOG, INTERFACE, SUPPLIER, SKU]
        .into_iter()
        .map(json_of)
        .collect()
}

fn envelopes(values: &[Value]) -> Vec<ArtifactEnvelope> {
    values.iter().cloned().map(envelope).collect()
}

fn acme() -> ExtensionNamespace {
    ExtensionNamespace("acme".to_owned())
}

/// The tenant id every fixture of the `acme` tenant layer is scoped to.
const ACME_TENANT: &str = "tenant_acme";

/// `(artifact id, code, pointer)` of every set finding; a tenant layer is
/// the `tenant_acme` tenant under `namespace`.
fn check_set(
    artifacts: &[Value],
    base: &[Value],
    namespace: Option<&ExtensionNamespace>,
) -> Vec<(String, String, String)> {
    check_layer(
        artifacts,
        base,
        namespace.map(|namespace| TenantLayer {
            tenant_id: ACME_TENANT,
            namespace,
        }),
    )
}

fn located(finding: norn_checker::Diagnostic) -> (String, String, String) {
    (
        finding.artifact_id.unwrap_or_default(),
        finding.code.as_str().to_owned(),
        finding.span.map_or_default(|span| span.pointer),
    )
}

/// `(artifact id, code, pointer)` of every finding of the combined entry
/// point ([`check_entity_artifacts`]); a tenant layer as in [`check_set`].
fn check_combined(
    artifacts: &[Value],
    base: &[Value],
    namespace: Option<&ExtensionNamespace>,
) -> Vec<(String, String, String)> {
    let registry: BTreeSet<PropertyTypeName> = BTreeSet::new();
    let base = envelopes(base);
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &base,
        tenant: namespace.map(|namespace| TenantLayer {
            tenant_id: ACME_TENANT,
            namespace,
        }),
    };
    check_entity_artifacts(&envelopes(artifacts), &context)
        .into_iter()
        .map(located)
        .collect()
}

/// `(artifact id, code, pointer)` of every set finding.
fn check_layer(
    artifacts: &[Value],
    base: &[Value],
    tenant: Option<TenantLayer<'_>>,
) -> Vec<(String, String, String)> {
    let registry: BTreeSet<PropertyTypeName> = BTreeSet::new();
    let base = envelopes(base);
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &base,
        tenant,
    };
    check_artifact_set_entity_model(&envelopes(artifacts), &context)
        .into_iter()
        .map(|finding| {
            (
                finding.artifact_id.unwrap_or_default(),
                finding.code.as_str().to_owned(),
                finding.span.map_or_default(|span| span.pointer),
            )
        })
        .collect()
}

fn one(found: &[(String, String, String)], artifact: &str, code: &str, pointer: &str) {
    assert_eq!(
        found,
        [(artifact.to_owned(), code.to_owned(), pointer.to_owned())],
        "expected exactly {code} on {artifact} at {pointer}"
    );
}

/// `(code, path)` of every per-artifact finding.
fn artifact_findings(value: Value) -> Vec<(String, String)> {
    validate_artifact(&envelope(value))
        .err()
        .unwrap_or_default()
        .into_iter()
        .map(|diagnostic| (diagnostic.code, diagnostic.path.unwrap_or_default()))
        .collect()
}

#[test]
fn layer_scope_mismatch_is_reported_at_the_scope() {
    let registry = registry_layer();

    let mut set = registry.clone();
    set[3]["scope"]["tenantId"] = json!("tenant_acme");
    one(
        &check_set(&set, &[], None),
        "retail.Sku.entity.v2",
        LAYER_SCOPE_MISMATCH,
        "/scope/tenantId",
    );

    let mut iface_set = registry.clone();
    iface_set[1]["scope"]["tenantId"] = json!("tenant_acme");
    let iface_findings = check_set(&iface_set, &[], None);
    assert!(
        iface_findings.iter().any(|(artifact, code, pointer)| {
            artifact == "party.Party.interface.v2"
                && code == LAYER_SCOPE_MISMATCH
                && pointer == "/scope/tenantId"
        }),
        "expected LAYER_SCOPE_MISMATCH on party.Party: {iface_findings:#?}"
    );
    assert!(
        iface_findings.iter().any(|(artifact, code, pointer)| {
            artifact == "purchasing.Supplier.entity.v2"
                && code == norn_checker::artifact_set::codes::INCOMPATIBLE_SCOPE
                && pointer == "/payload/objectType/implements/0"
        }),
        "expected INCOMPATIBLE_SCOPE on purchasing.Supplier: {iface_findings:#?}"
    );

    let mut extension = json_of(EXTENSION);
    extension["scope"]
        .as_object_mut()
        .expect("scope")
        .remove("tenantId");
    one(
        &check_set(&[extension], &registry, Some(&acme())),
        "acme.retail.Sku.extension.v2",
        LAYER_SCOPE_MISMATCH,
        "/scope",
    );

    let mut other = json_of(EXTENSION);
    other["artifactId"] = json!("acme.retail.Sku.extension.v2.other");
    other["scope"]["tenantId"] = json!("tenant_globex");
    other["payload"]["objectTypeExtension"]["properties"][0]["id"] = json!("acme__aisle");
    one(
        &check_set(&[json_of(EXTENSION), other], &registry, Some(&acme())),
        "acme.retail.Sku.extension.v2.other",
        LAYER_SCOPE_MISMATCH,
        "/scope/tenantId",
    );

    let mut first = json_of(EXTENSION);
    first["scope"]["tenantId"] = json!("tenant_globex");
    let mut second = first.clone();
    second["artifactId"] = json!("acme.retail.Sku.extension.v2.other");
    second["payload"]["objectTypeExtension"]["properties"][0]["id"] = json!("acme__aisle");
    let namespace = acme();
    assert_eq!(
        check_layer(
            &[first, second],
            &registry,
            Some(TenantLayer {
                tenant_id: ACME_TENANT,
                namespace: &namespace,
            }),
        ),
        [
            (
                "acme.retail.Sku.extension.v2".to_owned(),
                LAYER_SCOPE_MISMATCH.to_owned(),
                "/scope/tenantId".to_owned()
            ),
            (
                "acme.retail.Sku.extension.v2.other".to_owned(),
                LAYER_SCOPE_MISMATCH.to_owned(),
                "/scope/tenantId".to_owned()
            ),
        ]
    );

    let v1 = json_of(include_str!("../../../fixtures/ir/retail-sku.entity.json"));
    let mut tenant_scoped_v1 = v1;
    tenant_scoped_v1["scope"]["tenantId"] = json!("tenant_acme");
    assert_eq!(check_set(&[tenant_scoped_v1], &registry, None), []);
}

#[test]
fn the_set_check_is_fail_closed_alone_and_the_combined_check_reports_once() {
    let mut sku = json_of(SKU);
    sku["payload"]["objectType"]["properties"]
        .as_array_mut()
        .expect("properties")
        .push(json!({ "id": "title", "type": { "kind": "text" } }));
    assert_eq!(
        artifact_findings(sku.clone()),
        [(
            object_codes::DUPLICATE_PROPERTY_ID.to_owned(),
            "payload.objectType.properties[2].id".to_owned()
        )]
    );
    let mut set = registry_layer();
    set[3] = sku;
    let duplicate = (
        "retail.Sku.entity.v2".to_owned(),
        object_codes::DUPLICATE_PROPERTY_ID.to_owned(),
        "/payload/objectType/properties/2/id".to_owned(),
    );
    assert_eq!(check_set(&set, &[], None), std::slice::from_ref(&duplicate));
    assert_eq!(check_combined(&set, &[], None), [duplicate]);

    let mut broken = json_of(SUPPLIER);
    broken["payload"]["objectType"]["properties"] = json!("nope");
    let mut set = registry_layer();
    set[2] = broken;
    let found = check_set(&set, &[], None);
    assert!(
        found.contains(&(
            "purchasing.Supplier.entity.v2".to_owned(),
            ENTITY.to_owned(),
            "/payload".to_owned()
        )),
        "{found:?}"
    );

    let mut empty = json_of(SKU);
    empty["payload"]
        .as_object_mut()
        .expect("payload")
        .remove("objectType");
    let mut set = registry_layer();
    set[3] = empty.clone();
    let key = (
        "retail.Sku.entity.v2".to_owned(),
        ENTITY.to_owned(),
        "/payload".to_owned(),
    );
    let per_artifact: Vec<(String, String, String)> = check_artifact(&envelope(empty))
        .into_iter()
        .map(located)
        .collect();
    assert_eq!(
        per_artifact,
        std::slice::from_ref(&key),
        "per-artifact finding"
    );
    assert_eq!(
        check_set(&set, &[], None),
        std::slice::from_ref(&key),
        "set check alone"
    );
    assert_eq!(check_combined(&set, &[], None), [key], "combined");
}
