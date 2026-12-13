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
fn effective(artifacts: &[ArtifactEnvelope]) -> norn_checker::entity_instance::EffectiveCatalog {
    ScopedView::uniform(artifacts, &std::collections::BTreeSet::new()).into_catalog()
}

#[test]
fn ref_and_interface_constraints_conjoin_on_the_effective_property() {
    let artifacts =
        [CATALOG, INTERFACE, SUPPLIER].map(|s| serde_json::from_str(s).expect("fixture"));
    let catalog = effective(&artifacts);
    let supplier = catalog
        .object_type("purchasing.Supplier.entity.v2")
        .expect("the supplier artifact defines an object type")
        .expect("the supplier resolves");
    assert_eq!(supplier.unsupported(), None);
    assert_eq!(supplier.interfaces[0].as_str(), "party.Party");
    let property = |name: &str| supplier.property(name).expect("effective property");
    let display = property("display_name");
    let text = EffectiveKind::Base(PropertyType::Text { format: None });
    assert_eq!(display.kind, text);
    assert_eq!(display.constraints.len(), 3);
    for (field, valid, invalid) in [
        (display, "Acme", ""),
        (property("supplier_code"), "S-000123", "S-12"),
    ] {
        field.check_value(&json!(valid)).expect("within bounds");
        let result = field.check_value(&json!(invalid));
        assert!(matches!(result, Err(InstanceError::ConstraintViolation(_))));
    }
    let record = json!({"supplier_code":"S-000123"});
    let key = supplier.keys[0].value(supplier, record.as_object().expect("object"));
    assert_eq!(key, Some(vec![KeyComponent::Text("S-000123".to_owned())]));
    let lineage = catalog.lineage("purchasing.Supplier").expect("supplier");
    assert_eq!(lineage.len(), 1);
}

#[test]
fn property_and_computed_markings_accumulate_from_shared_types_and_interfaces() {
    let email = json!({"id":"email","type":{"kind":"ref","name":"test.email"}});
    let marks = json!({"entityVersion":"2.0","markings":[
        {"id":"pii.contact","label":"Contact","severity":"moderate","category":"pii.contact","mask":{"kind":"redacted"}},
        {"id":"confidential.finance","label":"Finance","severity":"high","category":"confidential.finance","mask":{"kind":"redacted"}}
    ]});
    let types = json!([{"name":"test.email","type":{"kind":"text","format":"email"},"markings":["pii.contact"]}]);
    let contact = ir::interface(json!({
        "name":"test.Contact","markings":["confidential.finance"],"properties":[email]
    }));
    let person = ir::entity(json!({
        "name":"test.Person","implements":["test.Contact"],"properties":[email,
            {"id":"email_copy","type":{"kind":"text"},"computed":ir::computed_program("text-read-email")},
            {"id":"email_derived","type":{"kind":"text"},"computed":ir::computed_program("text-read-email-copy")}
        ]
    }));
    let catalog = effective(&[
        entity("test.markings", &marks),
        catalog("test.property-types", &types),
        entity("test.contact-interface", &contact),
        entity("test.person", &person),
    ]);
    let person = catalog
        .object_type("test.person")
        .expect("person artifact defines an object type")
        .expect("markings do not require catalog data in effective-model construction");
    let expected = [
        norn_ir::MarkingId("confidential.finance".to_owned()),
        norn_ir::MarkingId("pii.contact".to_owned()),
    ];
    for (name, source) in [
        ("email", None),
        ("email_copy", Some("email")),
        ("email_derived", Some("email_copy")),
    ] {
        let property = person.property(name).expect("property is effective");
        assert_eq!(property.markings, expected, "{name}");
        let inputs = source.map(|id| {
            norn_checker::ComputedInputs::Named(vec![norn_ir::PropertyId(id.to_owned())])
        });
        assert_eq!(property.computed_inputs(), inputs.as_ref(), "{name}");
    }
}

#[test]
fn historical_oversized_type_and_link_names_remain_projectable_but_not_admissible() {
    let long_type_name = format!("test.{}", "T".repeat(300));
    let long_link_id = format!("historical_{}", "l".repeat(280));
    let target = ir::entity(json!({"name":long_type_name,"properties":[]}));
    let customer = ir::entity(json!({"name":"test.Customer","properties":[],"links":[{
        "id":long_link_id,"target":long_type_name,"cardinality":{"to":"one","from":"many"}
    }]}));
    let artifacts = [
        entity("test.long-type.entity.v2", &target),
        entity("test.customer.entity.v2", &customer),
    ];
    let catalog = effective(&artifacts);
    catalog
        .object_type_named(&long_type_name)
        .expect("historical type is indexed")
        .expect("admission-only byte limits do not hide retained contracts");
    let customer_type = catalog
        .object_type_named("test.Customer")
        .expect("customer type is indexed")
        .expect("its historical oversized link remains readable");
    assert!(customer_type.links.is_declared());
    let links = catalog
        .links_for_object_type("test.Customer")
        .expect("customer links");
    assert_eq!(links[0].id.as_str(), long_link_id);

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
    let catalog = effective(&[artifacts[0].clone(), invalid_customer]);
    let customer = catalog.object_type_named("test.Customer").expect("indexed");
    let error = customer.expect_err("invalid link grammar blocks the effective type");
    assert_eq!(
        error.code.as_str(),
        "object_type.validation.invalid_link_id"
    );
}

fn entity(artifact_id: &str, payload: &Value) -> ArtifactEnvelope {
    serde_json::from_value(json!({
        "irVersion":"0.1.0", "artifactId":artifact_id, "kind":"entity",
        "namespace":"test", "name":artifact_id, "version":"0.1.0", "lifecycle":"active",
        "scope":{"orgId":"org_demo"}, "dependencies":[], "provenance":{"source":"authoring_sdk"},
        "payload":payload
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
    use norn_checker::entity_instance::EffectiveProperty;
    let text = ir::primitive("text");
    for (ty, constraints, nested, valid) in [
        (text.clone(), json!({"minLength":2}), false, false),
        (text.clone(), json!({"minLength":2}), true, false),
        (text.clone(), json!({"pattern":"^..$"}), false, false),
        (text.clone(), json!({"pattern":"^..$"}), true, false),
        (text, json!({"maxLength":1,"pattern":"^é$"}), false, true),
        (ir::enum_type(&["é"]), json!({}), false, true),
    ] {
        let leaf = json!({"id":"name","type":ty,"constraints":constraints});
        let value = json!({"name":"e\u{301}"});
        let record = |member: Value| json!({"kind":"record","members":[member]});
        let (member, wire) = if nested {
            (
                ir::property("detail", record(leaf)),
                json!({"detail":value}),
            )
        } else {
            (leaf, value)
        };
        let declaration =
            serde_json::from_value(ir::property("data", record(member))).expect("declaration");
        let property = EffectiveProperty::from_declared_property(&declaration, &[]);
        let runtime = norn_ir::RuntimeValue::from_json(wire.clone()).expect("runtime");
        assert_eq!(property.check_value(&wire).is_ok(), valid, "{wire}");
        assert_eq!(
            property.check_runtime_value(&runtime).is_ok(),
            valid,
            "{wire}"
        );
        if !valid {
            continue;
        }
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
