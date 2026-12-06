#![allow(clippy::expect_used, missing_docs, reason = "integration-test crate")]

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::{checker_fixture::check_set, core_preservation_fixtures::read_json, ir_fixture as ir};
use norn_checker::{
    ArtifactRef, Diagnostic,
    mapping::{CompiledMapping, SourceDocument, codes, compile_mapping_artifact, mapping_key},
};
use norn_ir::{
    ArtifactDependency, ArtifactEnvelope, RuntimeValue, mapping::MappedRecord,
    provenance::UtcTimestamp,
};
use norn_testkit::{hegel, insta};
use serde_json::{Value, json};

const ERP: Fixture = Fixture {
    source: "erpnext.source_schema",
    mapping: "erpnext.norn_core",
    schema_json: include_str!("../../norn-ir/tests/fixtures/source_schema/frappe.json"),
    mapping_json: include_str!("../../norn-ir/tests/fixtures/mapping/erpnext.mapping.json"),
};

const FASHION: Fixture = Fixture {
    source: "erpnext.fashion_source_schema",
    mapping: "erpnext.fashion_item.mapping",
    schema_json: include_str!("fixtures/mapping/toy-variant.source-schema.json"),
    mapping_json: include_str!(
        "../../norn-ir/tests/fixtures/mapping/fashion-size-color.mapping.json"
    ),
};

struct Fixture {
    source: &'static str,
    mapping: &'static str,
    schema_json: &'static str,
    mapping_json: &'static str,
}

fn parse(input: &str) -> Value {
    serde_json::from_str(input).expect("fixture JSON")
}

fn envelope(id: &str, kind: &str, payload: &Value) -> ArtifactEnvelope {
    serde_json::from_value(
        ir::Envelope::draft(id, kind, "erpnext", id, "0.1.0")
            .scoped(ir::demo_scope())
            .provenance(json!({"source":"import"}))
            .payload(payload.clone()),
    )
    .expect("envelope decodes")
}

fn dependency(artifact: &ArtifactEnvelope) -> ArtifactDependency {
    ArtifactDependency {
        artifact_id: artifact.artifact_id.clone(),
        version: Some(artifact.version.clone()),
        kind: artifact.kind(),
        required: true,
    }
}

fn paths(directory: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(directory)
        .expect("fixtures directory")
        .map(|entry| entry.expect("directory entry").path())
        .collect();
    paths.sort();
    paths
}

fn models() -> Vec<ArtifactEnvelope> {
    paths(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mapping/model"))
        .iter()
        .map(|path| serde_json::from_value(read_json(path)).expect("model envelope"))
        .collect()
}

fn patch(document: &mut Value, path: &str, value: Value) {
    if let Some(existing) = document.pointer_mut(path) {
        *existing = value;
    } else {
        let (parent, key) = path.rsplit_once('/').expect("member pointer");
        let object = document
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .expect("fixture object");
        drop(object.insert(key.to_owned(), value));
    }
}

fn array<'a>(document: &'a mut Value, path: &str) -> &'a mut Vec<Value> {
    document
        .pointer_mut(path)
        .and_then(Value::as_array_mut)
        .expect("fixture array")
}

fn edit_artifact(artifact: &mut ArtifactEnvelope, edit: impl FnOnce(&mut Value)) {
    let mut wire = serde_json::to_value(&*artifact).expect("artifact JSON");
    edit(&mut wire);
    *artifact = serde_json::from_value(wire).expect("edited envelope");
}

impl Fixture {
    fn payload(&self) -> Value {
        parse(self.mapping_json)
    }
    fn schema(&self) -> Value {
        parse(self.schema_json)
    }

    fn set(
        &self,
        mut payload: Value,
        schema: &Value,
        mut pool: Vec<ArtifactEnvelope>,
        keep_hash: bool,
    ) -> (ArtifactEnvelope, Vec<ArtifactEnvelope>) {
        let source = envelope(self.source, "source_schema", schema);
        if !keep_hash {
            *payload
                .pointer_mut("/source/sha256")
                .expect("source hash field") =
                json!(ArtifactRef::of(&source).expect("source hash").sha256);
        }
        pool.push(source);
        let mut mapping = envelope(self.mapping, "mapping", &payload);
        mapping.dependencies = pool.iter().map(dependency).collect();
        (mapping, pool)
    }

    fn check(&self, payload: Value, schema: &Value) -> Vec<Diagnostic> {
        let (mapping, pool) = self.set(payload, schema, models(), false);
        check_candidate(mapping, pool)
    }

    fn compile(
        &self,
        payload: Value,
        schema: &Value,
        pool: Vec<ArtifactEnvelope>,
    ) -> CompiledMapping {
        let (mapping, pool) = self.set(payload, schema, pool, false);
        compile(&mapping, pool).expect("mapping compiles")
    }
}

fn candidate(mapping: ArtifactEnvelope, mut pool: Vec<ArtifactEnvelope>) -> Vec<ArtifactEnvelope> {
    pool.push(mapping);
    pool
}

fn compile(
    mapping: &ArtifactEnvelope,
    pool: Vec<ArtifactEnvelope>,
) -> Result<CompiledMapping, Vec<Diagnostic>> {
    compile_mapping_artifact(mapping, &candidate(mapping.clone(), pool), &[])
}

fn edit_model(pool: &mut [ArtifactEnvelope], id: &str, edit: impl FnOnce(&mut Value)) {
    let artifact = pool
        .iter_mut()
        .find(|a| a.artifact_id == id)
        .expect("model artifact");
    edit_artifact(artifact, edit);
}

fn check_candidate(mapping: ArtifactEnvelope, pool: Vec<ArtifactEnvelope>) -> Vec<Diagnostic> {
    check_set(&candidate(mapping, pool), &[])
}

fn document(dataset: &str, data: &Value) -> SourceDocument {
    SourceDocument::from_json(
        dataset,
        &data.to_string(),
        Some(UtcTimestamp("2026-09-30T09:00:00Z".into())),
    )
    .expect("source document")
}

fn item(
    name: &str,
    title: &str,
    template: Option<&str>,
    attributes: &[(&str, &str, &str)],
) -> Value {
    let rows = attributes
        .iter()
        .map(|(id, attribute, value)| {
            json!({
                "name":id, "parent":name, "attribute":attribute, "attribute_value":value
            })
        })
        .collect::<Vec<_>>();
    json!({"name":name,"item_code":name,"item_name":title,"variant_of":template,"attributes":rows})
}

fn order(name: &str, customer: &str, total: &Value, status: u8, items: &Value) -> Value {
    json!({"doctype":"Sales Order","name":name,"customer":customer,"transaction_date":"2026-09-29",
        "grand_total":total,"docstatus":status,"items":items})
}

fn now() -> UtcTimestamp {
    UtcTimestamp("2026-10-01T00:00:00Z".into())
}

fn encoded(records: &[MappedRecord]) -> RuntimeValue {
    norn_ir::runtime::encode(records).expect("mapped records encode")
}

#[test]
fn compiled_fixtures() {
    let (mapping, mut pool) = ERP.set(ERP.payload(), &ERP.schema(), models(), false);
    assert_eq!(check_set(&pool, &[]), []);
    assert_eq!(mapping_key(&mapping), format!("{}@0.1.0", ERP.mapping));
    pool.push(envelope(
        "erpnext.mapping_pack",
        "business_pack",
        &json!({
            "packId":"erpnext.mapping_pack", "packVersion":"0.1.0", "artifacts":[
                {"artifactId":ERP.source,"kind":"source_schema","version":"0.1.0"},
                {"artifactId":ERP.mapping,"kind":"mapping","version":"0.1.0"}
            ]
        }),
    ));
    assert_eq!(
        check_set(&candidate(mapping.clone(), pool.clone()), &[]),
        []
    );
    let compiled = compile(&mapping, pool).expect("ERP compile");
    let actions = compiled
        .actions()
        .iter()
        .map(|a| a.action_id.as_str())
        .collect::<Vec<_>>();
    insta::assert_snapshot!(format!("{}\n", actions.join("\n")), @r"
        erpnext.norn_core.customer.observe
        erpnext.norn_core.sales_order.observe
        erpnext.norn_core.sales_order.status.submit
        erpnext.norn_core.sales_order.status.cancel
    ");
    assert_eq!(
        check_set(
            &[models().as_slice(), compiled.action_artifacts()].concat(),
            &[]
        ),
        []
    );

    let customer = document(
        "Customer",
        &json!({"doctype":"Customer","name":"CUST-0001",
        "customer_name":"  Acme Trading ","customer_type":"Company","custom_loyalty_tier":""}),
    );
    let order = document(
        "Sales Order",
        &order(
            "SAL-ORD-0001",
            "CUST-0001",
            &json!(1250.5),
            1,
            &json!([{"name":"row-1","parent":"SAL-ORD-0001","item_code":"SKU-1","qty":2}]),
        ),
    );
    let fashion = FASHION.compile(FASHION.payload(), &FASHION.schema(), models());
    let template = document("Item", &item("ONE-DRS-001", "One Dress", None, &[]));
    let variant = document(
        "Item",
        &item(
            "ONE-DRS-001-S-BLK",
            "  ONE-DRS-001-S-BLK  ",
            Some("ONE-DRS-001"),
            &[
                ("ONE-DRS-001-S-BLK-Size", "Size", "S"),
                ("ONE-DRS-001-S-BLK-Color", "Color", "Black"),
            ],
        ),
    );
    for (mapping, docs, golden) in [
        (
            compiled,
            [customer, order],
            include_str!("fixtures/mapping/compiled-records.json"),
        ),
        (
            fashion,
            [template, variant],
            include_str!("fixtures/mapping/fashion-size-color-records.json"),
        ),
    ] {
        let expected = RuntimeValue::from_json_text(golden).expect("record golden");
        for _ in 0..2 {
            assert_eq!(
                encoded(&mapping.apply(&docs, &now()).expect("records map")),
                expected
            );
        }
        assert_eq!(mapping.coverage().len(), 2);
    }
}

fn customer(name: &str, kind: &str, tier: &Value) -> SourceDocument {
    document(
        "Customer",
        &json!({"name":name,"customer_name":"  Party  ","customer_type":kind,"custom_loyalty_tier":tier}),
    )
}

#[test]
fn link_and_key_model() {
    const CLAIM: &str = "norn.ObservedLinkClaim.entity";
    let schema = ERP.schema();
    for has_claim in [false, true] {
        for has_link in [false, true] {
            let mut payload = ERP.payload();
            if !has_link {
                patch(&mut payload, "/maps/1/links", json!([]));
                patch(
                    &mut payload,
                    "/maps/1/gaps",
                    json!([{"member":"counterparty","reason":"deferred"}]),
                );
            }
            let mut pool = models();
            pool.retain(|a| has_claim || a.artifact_id != CLAIM);
            let (mapping, pool) = ERP.set(payload, &schema, pool, false);
            let diagnostics = check_candidate(mapping, pool);
            assert_eq!(
                diagnostics.len(),
                usize::from(has_link && !has_claim),
                "{diagnostics:?}"
            );
            assert!(diagnostics.iter().all(|d| {
                d.code == codes::LINK_CLAIM_TYPE_MISSING
                    && d.span
                        .as_ref()
                        .is_some_and(|s| s.pointer.ends_with("/maps/1/links"))
            }));
        }
    }

    let mut payload = ERP.payload();
    array(&mut payload, "/maps/1/links").push(json!({
        "link":"second_party", "targetMap":"customer", "key":"input.name"
    }));
    let mut pool = models();
    edit_model(&mut pool, "commerce.SalesOrder.entity", |wire| {
        let links = wire
            .pointer_mut("/payload/objectType/links")
            .and_then(Value::as_array_mut)
            .expect("event roles");
        let mut role = links.first().expect("first role").clone();
        patch(&mut role, "/id", json!("second_party"));
        links.push(role);
    });
    let compiled = ERP.compile(payload, &schema, pool);
    hegel::Hegel::new(|tc| {
        let suffix = tc.draw(hegel::generators::integers::<u32>());
        let key = format!("EVENT-{suffix}");
        let party = format!("PARTY-{suffix}");
        let docs = [
            customer(&party, "Company", &json!("")),
            customer(&key, "Company", &json!("")),
            document(
                "Sales Order",
                &order(&key, &party, &json!(1), 0, &json!([])),
            ),
        ];
        let records = compiled.apply(&docs, &now()).expect("event maps");
        let event = records
            .iter()
            .find(|r| r.map == "sales_order")
            .expect("event record");
        let [first, second]: &[_; 2] = event.links.as_slice().try_into().expect("two event roles");
        assert_eq!((&event.key, &first.key, &second.key), (&key, &key, &key));
        assert_eq!((&first.target_key, &second.target_key), (&party, &key));
        assert_ne!(first.provenance.transform, second.provenance.transform);
    })
    .settings(
        hegel::Settings::new()
            .test_cases(32)
            .derandomize(true)
            .database(None),
    )
    .run();
}
