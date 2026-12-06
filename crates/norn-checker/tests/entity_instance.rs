#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::needless_pass_by_value,
    missing_docs,
    reason = "integration-test crate"
)]

//! effective object types for instance validation, built from a set of
//! `entity` artifacts with the whole-model check's own tables.

use crate::ir_fixture as ir;
use norn_checker::entity_scopes::ScopedView;
use norn_checker::{
    EffectiveKind, EntityArtifactSetContext, InstanceError, KeyComponent, check_artifact_set,
};
use norn_ir::{ArtifactEnvelope, PropertyType};
use serde_json::{Value, json};

const CATALOG: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/commerce.property-types.entity.json");
const INTERFACE: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/party.interface.entity.json");
const SUPPLIER: &str =
    include_str!("../../../fixtures/ir/entity-v2/artifact-set/purchasing-supplier.entity.json");
fn envelopes(sources: &[&str]) -> Vec<ArtifactEnvelope> {
    sources
        .iter()
        .map(|source| serde_json::from_str(source).expect("fixture should decode"))
        .collect()
}

#[test]
fn ref_and_interface_constraints_conjoin_on_the_effective_property() {
    let catalog = ScopedView::uniform(
        &envelopes(&[CATALOG, INTERFACE, SUPPLIER]),
        &std::collections::BTreeSet::new(),
    )
    .into_catalog();
    let supplier = catalog
        .object_type("purchasing.Supplier.entity.v2")
        .expect("the supplier artifact defines an object type")
        .expect("the supplier resolves");
    assert_eq!(supplier.unsupported(), None);
    assert_eq!(supplier.interfaces[0].as_str(), "party.Party");
    let display_name = supplier
        .property("display_name")
        .expect("display_name is effective");
    assert_eq!(
        display_name.kind,
        EffectiveKind::Base(PropertyType::Text { format: None })
    );
    assert_eq!(display_name.constraints.len(), 3);
    display_name
        .check_value(&json!("Acme"))
        .expect("a name within every bound is admitted");
    assert!(matches!(
        display_name.check_value(&json!("")),
        Err(InstanceError::ConstraintViolation(_))
    ));
    let code = supplier
        .property("supplier_code")
        .expect("supplier_code is effective");
    code.check_value(&json!("S-000123"))
        .expect("a matching code is admitted");
    assert!(matches!(
        code.check_value(&json!("S-12")),
        Err(InstanceError::ConstraintViolation(_))
    ));
    assert_eq!(
        supplier.keys[0].value(
            supplier,
            json!({ "supplier_code": "S-000123" })
                .as_object()
                .expect("object")
        ),
        Some(vec![KeyComponent::Text("S-000123".to_owned())])
    );
    assert_eq!(
        catalog
            .lineage("purchasing.Supplier")
            .map(<[norn_ir::ObjectTypeName]>::len),
        Some(1)
    );
}

#[test]
fn property_and_computed_markings_accumulate_from_shared_types_and_interfaces() {
    let artifacts = envelopes(&[
        r#"{
          "irVersion":"0.1","artifactId":"test.markings","kind":"entity",
          "namespace":"test","name":"Markings","version":"0.1.0","lifecycle":"active",
          "scope":{"orgId":"org_demo"},"dependencies":[],"provenance":{"source":"authoring_sdk"},
          "payload":{"entityVersion":"2.0","markings":[
            {"id":"pii.contact","label":"Contact","severity":"moderate","category":"pii.contact","mask":{"kind":"redacted"}},
            {"id":"confidential.finance","label":"Finance","severity":"high","category":"confidential.finance","mask":{"kind":"redacted"}}
          ]}
        }"#,
        r#"{
          "irVersion":"0.1","artifactId":"test.property-types","kind":"entity",
          "namespace":"test","name":"Property types","version":"0.1.0","lifecycle":"active",
          "scope":{"orgId":"org_demo"},"dependencies":[],"provenance":{"source":"authoring_sdk"},
          "payload":{"entityVersion":"2.0","propertyTypes":[
            {"name":"test.email","type":{"kind":"text","format":"email"},"markings":["pii.contact"]}
          ]}
        }"#,
        r#"{
          "irVersion":"0.1","artifactId":"test.contact-interface","kind":"entity",
          "namespace":"test","name":"Contact","version":"0.1.0","lifecycle":"active",
          "scope":{"orgId":"org_demo"},"dependencies":[],"provenance":{"source":"authoring_sdk"},
          "payload":{"entityVersion":"2.0","interface":{
            "name":"test.Contact","markings":["confidential.finance"],"properties":[
              {"id":"email","type":{"kind":"ref","name":"test.email"}}
            ]
          }}
        }"#,
        r#"{
          "irVersion":"0.1","artifactId":"test.person","kind":"entity",
          "namespace":"test","name":"Person","version":"0.1.0","lifecycle":"active",
          "scope":{"orgId":"org_demo"},"dependencies":[],"provenance":{"source":"authoring_sdk"},
          "payload":{"entityVersion":"2.0","objectType":{
            "name":"test.Person","implements":["test.Contact"],"properties":[
              {"id":"email","type":{"kind":"ref","name":"test.email"}},
              {"id":"email_copy","type":{"kind":"text"},"computed":"self.email"},
              {"id":"email_derived","type":{"kind":"text"},"computed":"self.email_copy"}
            ]
          }}
        }"#,
    ]);
    let catalog =
        ScopedView::uniform(&artifacts, &std::collections::BTreeSet::new()).into_catalog();
    let person = catalog
        .object_type("test.person")
        .expect("person artifact defines an object type")
        .expect("markings do not require catalog data in effective-model construction");
    let expected = [
        norn_ir::MarkingId("confidential.finance".to_owned()),
        norn_ir::MarkingId("pii.contact".to_owned()),
    ];
    for property in ["email", "email_copy", "email_derived"] {
        assert_eq!(
            person
                .property(property)
                .expect("property is effective")
                .markings,
            expected,
            "computed dependency propagation should retain every upstream marking"
        );
    }
    assert_eq!(
        person
            .property("email")
            .expect("stored property")
            .computed_inputs(),
        None
    );
    assert_eq!(
        person
            .property("email_copy")
            .expect("computed property")
            .computed_inputs(),
        Some(&norn_checker::ComputedInputs::Named(vec![
            norn_ir::PropertyId("email".to_owned())
        ]))
    );
    assert_eq!(
        person
            .property("email_derived")
            .expect("transitively computed property")
            .computed_inputs(),
        Some(&norn_checker::ComputedInputs::Named(vec![
            norn_ir::PropertyId("email_copy".to_owned())
        ]))
    );
}

#[test]
fn historical_oversized_type_and_link_names_remain_projectable_but_not_admissible() {
    let long_type_name = format!("test.{}", "T".repeat(300));
    let long_link_id = format!("historical_{}", "l".repeat(280));
    let long_type = entity(
        "test.long-type.entity.v2",
        &ir::entity(json!({ "name": long_type_name, "properties": [] })),
    );
    let customer = entity(
        "test.customer.entity.v2",
        &ir::entity(json!({
            "name": "test.Customer",
            "properties": [],
            "links": [{
                "id": long_link_id,
                "target": long_type_name,
                "cardinality": { "to": "one", "from": "many" }
            }]
        })),
    );
    let artifacts = [long_type, customer];

    let catalog =
        ScopedView::uniform(&artifacts, &std::collections::BTreeSet::new()).into_catalog();
    catalog
        .object_type_named(&long_type_name)
        .expect("historical type is indexed")
        .expect("admission-only byte limits do not hide retained contracts");
    let customer_type = catalog
        .object_type_named("test.Customer")
        .expect("customer type is indexed")
        .expect("its historical oversized link remains readable");
    assert!(customer_type.links.is_declared());
    assert_eq!(
        catalog
            .links_for_object_type("test.Customer")
            .expect("customer links remain projected")[0]
            .id
            .as_str(),
        long_link_id
    );

    let registry = std::collections::BTreeSet::new();
    let findings = check_artifact_set(
        &artifacts,
        &EntityArtifactSetContext {
            registry: &registry,
            base: &[],
            tenant: None,
        },
    );
    assert!(
        findings
            .iter()
            .any(|finding| { finding.code.as_str() == "identifier.validation.too_long" })
    );

    let mut invalid_customer = serde_json::to_value(&artifacts[1]).expect("artifact JSON");
    invalid_customer["payload"]["objectType"]["links"][0]["id"] =
        json!(format!("bad-id-{}", "l".repeat(280)));
    let invalid_customer: ArtifactEnvelope =
        serde_json::from_value(invalid_customer).expect("artifact remains decodable");
    let catalog = ScopedView::uniform(
        &[artifacts[0].clone(), invalid_customer],
        &std::collections::BTreeSet::new(),
    )
    .into_catalog();
    assert_eq!(
        catalog
            .object_type_named("test.Customer")
            .expect("customer type is indexed")
            .expect_err("invalid link grammar still blocks the effective type")
            .code
            .as_str(),
        "object_type.validation.invalid_link_id"
    );
}

fn entity(artifact_id: &str, payload: &Value) -> ArtifactEnvelope {
    serde_json::from_value(json!({
        "irVersion": "0.1.0",
        "artifactId": artifact_id,
        "kind": "entity",
        "namespace": "test",
        "name": artifact_id,
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": { "orgId": "org_demo" },
        "dependencies": [],
        "provenance": { "source": "authoring_sdk" },
        "payload": payload
    }))
    .expect("envelope should decode")
}

fn catalog(artifact_id: &str, property_types: &Value) -> ArtifactEnvelope {
    entity(
        artifact_id,
        &json!({ "entityVersion": "2.0", "propertyTypes": property_types }),
    )
}

#[test]
fn record_text_constraints_check_the_persisted_nfc_representation() {
    for nested in [false, true] {
        for constraints in [json!({"minLength":2}), json!({"pattern":"^..$"})] {
            let leaf = json!({"id":"name","type":{"kind":"text"},"constraints":constraints});
            let member = if nested {
                json!({"id":"detail","type":{"kind":"record","members":[leaf]}})
            } else {
                leaf
            };
            let declaration = serde_json::from_value(ir::property(
                "data",
                json!({"kind":"record","members":[member]}),
            ))
            .expect("declaration");
            let property = norn_checker::entity_instance::EffectiveProperty::from_declared_property(
                &declaration,
                &[],
            );
            let wire = if nested {
                json!({"detail":{"name":"e\u{301}"}})
            } else {
                json!({"name":"e\u{301}"})
            };
            let runtime = norn_ir::RuntimeValue::from_json(wire.clone()).expect("runtime");
            assert!(property.check_value(&wire).is_err());
            assert!(property.check_runtime_value(&runtime).is_err());
        }
    }

    for (property_type, constraints) in [
        (
            json!({"kind":"text"}),
            json!({"maxLength":1,"pattern":"^é$"}),
        ),
        (ir::enum_type(&["é"]), json!({})),
    ] {
        let declaration = serde_json::from_value(ir::property(
            "data",
            json!({"kind":"record","members":[{
                "id":"name","type":property_type,"constraints":constraints
            }]}),
        ))
        .expect("declaration");
        let property = norn_checker::entity_instance::EffectiveProperty::from_declared_property(
            &declaration,
            &[],
        );
        let wire = json!({"name":"e\u{301}"});
        let runtime = norn_ir::RuntimeValue::from_json(wire.clone()).expect("runtime");
        property
            .check_value(&wire)
            .expect("NFC-equivalent wire value");
        property
            .check_runtime_value(&runtime)
            .expect("NFC-equivalent runtime value");
        let encoded = norn_checker::property_codec::encode(norn_ir::PropertyKind::Record, &runtime)
            .expect("encode");
        let stored = norn_checker::property_codec::decode(norn_ir::PropertyKind::Record, &encoded)
            .expect("decode");
        assert_eq!(
            stored,
            norn_ir::RuntimeValue::from_json(json!({"name":"é"})).expect("NFC value")
        );
        property
            .check_runtime_value(&stored)
            .expect("the persisted value still satisfies the same contract");
    }
}
