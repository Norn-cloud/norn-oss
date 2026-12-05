#![allow(clippy::expect_used, missing_docs, reason = "integration-test crate")]

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use crate::{
    checker_fixture::{assert_code, check_set},
    core_preservation_fixtures::read_json,
    ir_fixture as ir,
};
use norn_checker::{
    ArtifactRef, Diagnostic,
    mapping::{
        CompiledMapping, SourceDocument, codes, compile_mapping_artifact, input_fields, mapping_key,
    },
    source_schema::decode_source_schema,
};
use norn_ir::{
    ArtifactDependency, ArtifactEnvelope, PropertyId, RuntimeValue, mapping::MappedRecord,
    provenance::UtcTimestamp,
};
use norn_testkit::{expect_test::expect, hegel};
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

fn patched(mut document: Value, edits: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    for (path, value) in edits {
        patch(&mut document, path, value);
    }
    document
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

fn row(label: &str, diagnostics: Vec<Diagnostic>, expected: &str) -> String {
    assert_code(&diagnostics, expected);
    let diagnostics = diagnostics
        .into_iter()
        .map(|d| {
            assert!(d.registration().is_some(), "{d:?}");
            d.span.map_or_else(
                || d.code.as_str().to_owned(),
                |span| format!("{} {}", d.code, span.pointer),
            )
        })
        .collect::<Vec<_>>();
    format!("{label} | {}\n", diagnostics.join(" | "))
}

fn refusal<T: std::fmt::Debug>(
    result: Result<T, Vec<Diagnostic>>,
    code: &str,
    reason: &str,
) -> Vec<Diagnostic> {
    let findings = result.expect_err(reason);
    assert!(
        findings
            .iter()
            .any(|d| d.code == code && d.message.contains(reason)),
        "{findings:?}"
    );
    findings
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
    expect![[r"
        erpnext.norn_core.customer.observe
        erpnext.norn_core.sales_order.observe
        erpnext.norn_core.sales_order.status.submit
        erpnext.norn_core.sales_order.status.cancel
    "]]
    .assert_eq(&format!("{}\n", actions.join("\n")));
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

fn field<'a>(schema: &'a mut Value, dataset: &str, name: &str) -> &'a mut Value {
    array(schema, "/fields")
        .iter_mut()
        .find(|f| {
            f.get("dataset").and_then(Value::as_str) == Some(dataset)
                && f.get("name").and_then(Value::as_str) == Some(name)
        })
        .expect("declared field")
}

fn marking_catalog() -> ArtifactEnvelope {
    envelope(
        "core.markings.entity",
        "entity",
        &json!({"entityVersion":"2.0","markings":[{
            "id":"privacy.source","label":"Private source","severity":"moderate","category":"privacy.source","mask":{"kind":"redacted"}
        }]}),
    )
}

#[test]
fn classified_dependencies_follow_expression_reads() {
    let mut rows = Vec::new();
    for (field_name, guard, key) in [
        (
            "customer",
            None,
            "input.customer == 'CLEAR' ? null : input.customer",
        ),
        ("name", None, "input.customer"),
        ("customer", Some("input.customer != ''"), "'C-1'"),
        ("customer", Some("input.customer != ''"), "null"),
    ] {
        let mut schema = ERP.schema();
        patch(
            field(&mut schema, "Sales Order", field_name),
            "/markings",
            json!(["privacy.source"]),
        );
        let mut payload = ERP.payload();
        patch(&mut payload, "/maps/1/links/0/key", json!(key));
        if let Some(guard) = guard {
            patch(&mut payload, "/maps/1/when", json!(guard));
        }
        let compiled = ERP.compile(
            payload,
            &schema,
            [models(), vec![marking_catalog()]].concat(),
        );
        let docs = ["C-1", "CLEAR"].map(|party| {
            document(
                "Sales Order",
                &order(party, party, &json!(1), 0, &json!([])),
            )
        });
        let diagnostics = compiled
            .apply(&docs, &now())
            .expect_err("classified association");
        assert_eq!(diagnostics.len(), docs.len());
        assert!(diagnostics.iter().all(|d| {
            d.message.contains("classified association")
                && d.message
                    .contains("unsupported until durable edge classification")
        }));
        rows.push(row(key, diagnostics, codes::EVALUATION_FAILED));
    }
    for (dataset, name) in [
        ("Item", "variant_of"),
        ("Item", "attributes"),
        ("Item Variant Attribute", "attribute"),
        ("Item Variant Attribute", "attribute_value"),
    ] {
        let mut schema = FASHION.schema();
        patch(
            field(&mut schema, dataset, name),
            "/markings",
            json!(["privacy.source"]),
        );
        let compiled = FASHION.compile(
            FASHION.payload(),
            &schema,
            [models(), vec![marking_catalog()]].concat(),
        );
        let doc = document(
            "Item",
            &item("ITEM", "Item", Some("PARENT"), &[("size", "Size", "S")]),
        );
        let mapped = compiled
            .apply(&[doc], &now())
            .expect("classified properties map");
        let size = mapped
            .first()
            .expect("variant")
            .property_provenance
            .get(&PropertyId("size".into()))
            .expect("size provenance");
        assert_eq!(
            size.markings
                .iter()
                .map(norn_ir::MarkingId::as_str)
                .collect::<Vec<_>>(),
            ["privacy.source"]
        );
    }
    expect![[r"
        input.customer == 'CLEAR' ? null : input.customer | mapping.runtime.evaluation_failed /documents/0 | mapping.runtime.evaluation_failed /documents/1
        input.customer | mapping.runtime.evaluation_failed /documents/0 | mapping.runtime.evaluation_failed /documents/1
        'C-1' | mapping.runtime.evaluation_failed /documents/0 | mapping.runtime.evaluation_failed /documents/1
        null | mapping.runtime.evaluation_failed /documents/0 | mapping.runtime.evaluation_failed /documents/1
    "]].assert_eq(&rows.concat());
}

#[test]
fn source_and_lifecycle_runtime_model() {
    let compiled = ERP.compile(ERP.payload(), &ERP.schema(), models());
    let sale = |total: Value| document("Sales Order", &order("SO", "C-1", &total, 1, &json!([])));
    assert_eq!(
        compiled.apply(&[sale(json!(1250.5))], &now()),
        compiled.apply(&[sale(json!("1250.5"))], &now())
    );
    for bad in ["1,250.50", "1.25e3", " 1250.5", "EGP 1250"] {
        let refusals = compiled
            .apply_explained(&[sale(json!(bad))], &now())
            .expect_err("strict decimal grammar");
        let refusal = refusals.first().expect("typed refusal");
        let field = refusal.field.as_ref().expect("refused field");
        assert_eq!(refusal.code, codes::INVALID_RECORD);
        assert_eq!((refusal.document, refusal.map.as_str()), (0, "sales_order"));
        assert_eq!(
            (field.field.as_str(), field.value.as_deref()),
            ("grand_total", Some(format!("{bad:?}").as_str()))
        );
        assert!(field.expected.contains("decimal") && field.reason.contains("JSON decimal"));
        assert!(refusal.diagnostic().message.contains("grand_total"));
    }
    let raw = order("SO", "C-1", &json!("EXACT"), 0, &json!([]))
        .to_string()
        .replace("\"EXACT\"", "9007199254740993.25");
    let doc = SourceDocument::from_json("Sales Order", &raw, None).expect("exact decimal");
    let records = compiled
        .apply(&[doc], &now())
        .expect("exact source ingress");
    assert_eq!(
        encoded(&records).pointer("/0/invocations/0/input/total_amount"),
        Some(&RuntimeValue::from_json_text("9007199254740993.25").expect("exact amount"))
    );
    assert_code(
        &compiled
            .apply(&[customer("C-1", "Unknown", &Value::Null)], &now())
            .expect_err("declared enum"),
        codes::INVALID_RECORD,
    );
    let payload = patched(ERP.payload(), [("/maps/0/subject", json!("''"))]);
    let empty = ERP.compile(payload, &ERP.schema(), models());
    assert_code(
        &empty
            .apply(&[customer("C-1", "Company", &json!(""))], &now())
            .expect_err("nonempty key"),
        codes::INVALID_KEY_VALUE,
    );

    let payload = patched(
        ERP.payload(),
        [(
            "/maps/1/lifecycles/0",
            json!({"property":"status","state":"'cancelled'"}),
        )],
    );
    let snapshot = ERP.compile(payload, &ERP.schema(), models());
    let records = snapshot
        .apply(&[sale(json!(1))], &now())
        .expect("observed lifecycle state");
    let record = records.first().expect("snapshot record");
    assert_eq!(record.invocations.len(), 1);
    let state = record.lifecycle_snapshots.first().expect("snapshot state");
    assert_eq!(
        (state.property.as_str(), state.state.as_str()),
        ("status", "cancelled")
    );
    assert_eq!(record.lifecycle_snapshots.len(), 1);

    check_code_set_origin();
    check_temporal_source_records();
}

fn check_code_set_origin() {
    use norn_expr::Type;
    for origin in ["declared", "inferred", "observed_candidate"] {
        for required in [false, true] {
            let mut schema = ERP.schema();
            for set in array(&mut schema, "/codeSets") {
                if set.get("field").and_then(Value::as_str) == Some("custom_loyalty_tier") {
                    patch(set, "/origin", json!(origin));
                }
            }
            patch(
                field(&mut schema, "Customer", "custom_loyalty_tier"),
                "/required",
                json!(required),
            );
            let decoded = decode_source_schema(&schema);
            if origin == "inferred" {
                assert_code(
                    &decoded.expect_err("inferred enumeration"),
                    "source_schema.validation.promoted_inference",
                );
                continue;
            }
            let decoded = decoded.expect("valid schema");
            assert!(input_fields(&decoded, "Supplier").is_none());
            let fields = input_fields(&decoded, "Customer").expect("declared dataset");
            let ty = fields.get("custom_loyalty_tier").expect("declared field");
            let base = if let Type::Optional(inner) = ty {
                inner
            } else {
                ty
            };
            assert_eq!(matches!(ty, Type::Optional(_)), !required);
            assert_eq!(matches!(base, Type::Enum { .. }), origin == "declared");
            assert_eq!(matches!(base, Type::Text { .. }), origin != "declared");
        }
    }
}

fn interpretation(members: &[Value]) -> (ArtifactEnvelope, Vec<ArtifactEnvelope>) {
    let mut pool = models();
    let layers = ["toy.capacity","toy.credit","toy.margin"].map(|id| envelope(id, "business_pack", &json!({
        "packId":id,"packVersion":"0.1","artifacts":[{"artifactId":"commerce.SalesOrder.entity","version":"0.1.0","kind":"entity"}]
    })));
    let pin = |artifact: &ArtifactEnvelope| {
        let pin = ArtifactRef::of(artifact).expect("retained pin");
        json!({"artifactId":pin.artifact_id,"version":pin.version,"sha256":pin.sha256})
    };
    let [source, target, _] = &layers;
    let mut mapping = envelope(
        "toy.capacity_credit",
        "mapping",
        &json!({
            "format":"norn.interpretation/1","role":"law_interpretation","sourceLayer":pin(source),"targetLayer":pin(target),"members":members
        }),
    );
    mapping.dependencies = layers.iter().map(dependency).collect();
    pool.extend(layers);
    (mapping, pool)
}

#[test]
fn interpretation_pin_and_member_model() {
    const UNSUPPORTED: &str = "mapping.interpretation.unsupported";
    const GAP: &str = "core.composition.mapping_gap";
    let member = |body: Value| {
        let binding =
            json!({"artifactId":"commerce.SalesOrder.entity","version":"0.1.0","member":body});
        json!({"source":binding,"target":binding})
    };
    let name = "commerce.SalesOrder";
    let mut members = vec![member(json!({"kind":"type","typeName":name}))];
    members.extend(
        [
            "order_number",
            "order_date",
            "total_amount",
            "is_large",
            "status",
        ]
        .map(|id| member(json!({"kind":"property","typeName":name,"property":id}))),
    );
    members.push(member(
        json!({"kind":"link","typeName":name,"link":"counterparty"}),
    ));
    members.extend(
        ["draft", "submitted", "cancelled"].map(|id| {
            member(json!({"kind":"state","typeName":name,"lifecycle":"status","state":id}))
        }),
    );
    members.extend(["submit", "cancel"].map(|id| {
        member(json!({"kind":"transition","typeName":name,"lifecycle":"status","transition":id}))
    }));
    check_target_contract(&members);
    let (complete, base) = interpretation(&members);
    retained_interpretation_planning(&complete, &base);
    let diagnostics = |mappings: &[ArtifactEnvelope], base: &[ArtifactEnvelope]| {
        norn_checker::mapping::check_mapping_artifacts(mappings, base, &BTreeSet::new())
    };
    let check = |mapping: &ArtifactEnvelope| diagnostics(std::slice::from_ref(mapping), &base);
    let findings = check(&complete);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_code(&findings, UNSUPPORTED);
    assert!(compile_mapping_artifact(&complete, &base, &[]).is_err());
    let mut rows = vec![row("complete interpretation", findings, UNSUPPORTED)];
    for _ in 0..members.len() {
        let mut rotated = complete.clone();
        edit_artifact(&mut rotated, |wire| {
            patch(wire, "/payload/members", json!(members));
        });
        assert_eq!(
            check(&rotated)
                .iter()
                .map(|d| d.code.as_str())
                .collect::<Vec<_>>(),
            [UNSUPPORTED]
        );
        edit_artifact(&mut rotated, |wire| {
            let removed = array(wire, "/payload/members").pop();
            assert!(removed.is_some());
        });
        assert_code(&check(&rotated), GAP);
        members.rotate_left(1);
    }
    for (member, value) in [
        ("/payload/members/0/source/version", json!("9.0.0")),
        (
            "/payload/members/0/source/member/typeName",
            json!("toy.Missing"),
        ),
        (
            "/payload/members/1/target",
            members
                .first()
                .and_then(|m| m.get("target"))
                .expect("type target")
                .clone(),
        ),
        ("/payload/members/0/transform", json!("self")),
    ] {
        let mut changed = complete.clone();
        edit_artifact(&mut changed, |wire| {
            patch(wire, member, value);
        });
        assert_code(&check(&changed), GAP);
    }
    rows.extend(endpoint_refusals(&complete, &base));
    expect![[r"
        complete interpretation | mapping.interpretation.unsupported /payload/role
        no required dependencies | mapping.interpretation.invalid_endpoint /payload/sourceLayer | mapping.interpretation.invalid_endpoint /payload/targetLayer | mapping.interpretation.unsupported /payload/role
        candidate-only endpoints | mapping.interpretation.invalid_endpoint /payload/sourceLayer | mapping.interpretation.invalid_endpoint /payload/targetLayer | core.composition.mapping_gap /payload/members | mapping.interpretation.unsupported /payload/role
    "]].assert_eq(&rows.concat());
}

fn endpoint_refusals(complete: &ArtifactEnvelope, base: &[ArtifactEnvelope]) -> Vec<String> {
    const ENDPOINT: &str = "mapping.interpretation.invalid_endpoint";
    let check = |mappings: &[ArtifactEnvelope], base: &[ArtifactEnvelope]| {
        norn_checker::mapping::check_mapping_artifacts(mappings, base, &BTreeSet::new())
    };
    for (path, id) in [
        ("/payload/sourceLayer", "toy.capacity"),
        ("/payload/targetLayer", "toy.credit"),
    ] {
        let expect_pin = |findings: Vec<Diagnostic>| {
            let spans = findings
                .iter()
                .filter(|d| d.code == ENDPOINT)
                .map(|d| d.span.as_ref().expect("pin span").pointer.as_str())
                .collect::<Vec<_>>();
            assert_eq!(spans, [path], "{findings:?}");
        };
        for (field, value) in [
            ("version", json!("0.2.0")),
            ("artifactId", json!("toy.unknown")),
            ("sha256", json!("a".repeat(64))),
        ] {
            let mut changed = complete.clone();
            edit_artifact(&mut changed, |wire| {
                patch(wire, &format!("{path}/{field}"), value);
            });
            expect_pin(check(&[changed], base));
        }
        let original = complete
            .dependencies
            .iter()
            .find(|d| d.artifact_id == id)
            .expect("pin dependency");
        for (count, required, version) in [
            (0, true, Some("0.1.0")),
            (2, true, Some("0.1.0")),
            (1, false, Some("0.1.0")),
            (1, true, None),
            (1, true, Some("0.2.0")),
        ] {
            let mut changed = complete.clone();
            changed.dependencies.retain(|d| d.artifact_id != id);
            changed.dependencies.extend(std::iter::repeat_n(
                ArtifactDependency {
                    version: version.map(str::to_owned),
                    required,
                    ..original.clone()
                },
                count,
            ));
            expect_pin(check(&[changed], base));
        }
        let mut missing = base.to_vec();
        missing.retain(|a| a.artifact_id != id);
        let retained = base
            .iter()
            .find(|a| a.artifact_id == id)
            .expect("retained pack")
            .clone();
        let mut edited = retained.clone();
        edited.name.push_str(" edited");
        for witnesses in [
            missing.clone(),
            [base.to_vec(), vec![retained.clone()]].concat(),
            [missing.clone(), vec![edited]].concat(),
        ] {
            expect_pin(check(std::slice::from_ref(complete), &witnesses));
        }
        expect_pin(check(&[retained, complete.clone()], &missing));
    }
    let mut unpinned = complete.clone();
    unpinned.dependencies.clear();
    vec![
        row(
            "no required dependencies",
            check(&[unpinned], base),
            ENDPOINT,
        ),
        row(
            "candidate-only endpoints",
            check(&[base, std::slice::from_ref(complete)].concat(), &[]),
            ENDPOINT,
        ),
    ]
}

fn retained_pool(base: &[ArtifactEnvelope]) -> norn_checker::obligations::RetainedLayers {
    use norn_checker::obligations::{DefinitionSource, RetainedLayer, RetainedLayers};
    let extension = |namespace: &str| {
        envelope(
            &format!("{namespace}.Customer.extension"),
            "entity",
            &ir::entity_extension(json!({"namespace":namespace,"target":"party.Customer",
            "properties":[ir::primitive_property(&format!("{namespace}__checked"),"boolean")]})),
        )
    };
    let mut installed = Vec::new();
    let receipts = [
        base.to_vec(),
        vec![extension("toy")],
        vec![extension("other")],
    ]
    .map(|artifacts| {
        let source =
            DefinitionSource::parse(&json!(artifacts).to_string(), &json!(installed).to_string())
                .expect("layer source");
        let encode = |artifacts: &[ArtifactEnvelope]| {
            artifacts
                .iter()
                .map(|a| norn_ir::runtime::encode(a).expect("exact envelope"))
                .collect::<Vec<_>>()
        };
        let checked = norn_checker::receipt::check_artifact_sources_with_receipt(
            &encode(&artifacts),
            &encode(&installed),
            &BTreeSet::new(),
            None,
            &norn_ir::ResourceLimitProfile::norn_limits_v1(),
            None,
        )
        .expect("layer receipt");
        assert!(checked.receipt.admitted, "{:?}", checked.diagnostics);
        installed.extend(artifacts);
        let receipt = String::from_utf8(checked.receipt.canonical_json().expect("receipt JSON"))
            .expect("receipt UTF-8");
        (
            source,
            receipt,
            checked.receipt.content_sha256().expect("receipt hash"),
        )
    });
    let layers = receipts
        .iter()
        .map(|(source, receipt, hash)| RetainedLayer {
            source,
            source_sha256: source.exact_digest(),
            receipt,
            receipt_sha256: hash,
        })
        .collect::<Vec<_>>();
    RetainedLayers::verify(&layers, &BTreeSet::new()).expect("verified retained authority")
}

fn retained_interpretation_planning(edge: &ArtifactEnvelope, base: &[ArtifactEnvelope]) {
    use norn_checker::obligations::{ApprovedContract, ChallengeError, DefinitionSource};
    let retained = retained_pool(base);
    let law_id = "toy.conservation.law";
    let mut wire = crate::core_preservation_fixtures::core_predicate_law(
        law_id,
        "toy.conservation",
        "commerce.SalesOrder",
        "commerce.SalesOrder.entity",
        "self.total_amount >= 0",
    );
    patch(
        &mut wire,
        "/payload/scope/root",
        json!({"kind":"company","id":"org_demo"}),
    );
    patch(&mut wire, "/payload/owner", json!("toy"));
    let mut law = envelope(law_id, "law", wire.get("payload").expect("law payload"));
    let order = base
        .iter()
        .find(|a| a.artifact_id == "commerce.SalesOrder.entity")
        .expect("protected order");
    law.dependencies = vec![dependency(order)];
    let source = |candidate: &[ArtifactEnvelope], base: &[ArtifactEnvelope]| {
        DefinitionSource::parse(&json!(candidate).to_string(), &json!(base).to_string())
            .expect("exact challenge input")
    };
    let approve = |candidate: &[ArtifactEnvelope]| {
        ApprovedContract::approve_retained(
            &source(candidate, retained.artifacts()),
            &retained,
            json!({"semantics":"identity"}),
            json!({"assumptions":[]}),
            json!({"required":"checked-proof"}),
        )
    };
    let approved = approve(std::slice::from_ref(&law)).expect("retained law approval");
    let challenge = |candidate: &[ArtifactEnvelope]| {
        approved.interpretation_challenge(&source(candidate, retained.artifacts()), &retained)
    };
    let candidate = [law.clone(), edge.clone()];
    assert!(
        approved
            .challenge_retained(&source(&candidate, retained.artifacts()), &retained)
            .is_err()
    );
    let proposal = challenge(&candidate).expect("interpretation proposals");
    let mut other_edge = edge.clone();
    other_edge.artifact_id = "toy.second_edge".into();
    let changed = challenge(&[law.clone(), edge.clone(), other_edge]).expect("independent edge");
    check_proposal_echo(&proposal, &changed);
    for (field, edit) in [
        (
            "/payload/scope/root",
            json!({"kind":"app","id":"missing-app"}),
        ),
        (
            "/payload/scope/root",
            json!({"kind":"pack","id":"missing-pack"}),
        ),
        ("/payload/condition", json!("self.total_amount >= 1")),
    ] {
        let mut changed = law.clone();
        edit_artifact(&mut changed, |wire| patch(wire, field, edit));
        if field.ends_with("/root") {
            assert_eq!(
                approve(std::slice::from_ref(&changed)).err(),
                Some(ChallengeError::NotAdmitted)
            );
        }
        assert_eq!(
            challenge(&[changed, edge.clone()]).err(),
            Some(ChallengeError::InvalidSubmission)
        );
    }
    let mut changed = retained.artifacts().to_vec();
    edit_model(&mut changed, &order.artifact_id, |wire| {
        patch(
            wire,
            "/payload/objectType/properties/2/type/unit",
            json!({"system":"ucum","code":"kg"}),
        );
    });
    let stale = source(&candidate, &changed);
    assert_eq!(
        approved.interpretation_challenge(&stale, &retained).err(),
        Some(ChallengeError::InvalidSubmission)
    );
    for index in 0..12 {
        let mut incomplete = edge.clone();
        edit_artifact(&mut incomplete, |wire| {
            drop(array(wire, "/payload/members").remove(index));
        });
        assert!(challenge(&[law.clone(), incomplete]).is_err());
    }
}

fn check_proposal_echo(
    proposal: &norn_checker::obligations::Challenge,
    changed: &norn_checker::obligations::Challenge,
) {
    use norn_checker::obligations::ChallengeError;
    assert_eq!(proposal.body().get("admitted"), Some(&json!(false)));
    assert_eq!(proposal.body().get("assessment"), Some(&json!("unknown")));
    let goals = proposal
        .body()
        .get("obligations")
        .and_then(Value::as_array)
        .expect("goals");
    let mapping_goals = goals
        .iter()
        .filter(|goal| {
            goal.pointer("/goal/kind")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind.starts_with("mapping_"))
        })
        .collect::<Vec<_>>();
    assert_eq!(mapping_goals.len(), 6);
    assert!(mapping_goals.iter().all(|goal| {
        goal.get("assessment") == Some(&json!("unknown"))
            && goal
                .pointer("/statement/laws")
                .and_then(Value::as_object)
                .is_some_and(|laws| !laws.is_empty())
    }));

    assert_ne!(proposal.sha256(), changed.sha256());
    assert_eq!(
        changed.bind_submission(proposal.body()),
        Err(ChallengeError::InvalidSubmission)
    );
    let mut forged = changed.body().clone();
    patch(&mut forged, "/assessment", json!("proved"));
    assert_eq!(
        changed.bind_submission(&forged),
        Err(ChallengeError::InvalidSubmission)
    );
    for index in 0..array(&mut forged, "/obligations").len() {
        let mut omitted = changed.body().clone();
        drop(array(&mut omitted, "/obligations").remove(index));
        assert_eq!(
            changed.bind_submission(&omitted),
            Err(ChallengeError::InvalidSubmission)
        );
    }
}

fn check_target_contract(members: &[Value]) {
    const TARGET: &str = "toy.Order.entity";
    const TARGET_PACK: &str = "toy.credit";
    let mut members = members.to_vec();
    for member in &mut members {
        patch(member, "/target/artifactId", json!(TARGET));
        patch(member, "/target/member/typeName", json!("toy.Order"));
    }
    let (mut candidate, mut pool) = interpretation(&members);
    let mut target = pool
        .iter()
        .find(|a| a.artifact_id == "commerce.SalesOrder.entity")
        .expect("order fixture")
        .clone();
    target.artifact_id = TARGET.into();
    edit_artifact(&mut target, |wire| {
        patch(wire, "/payload/objectType/name", json!("toy.Order"));
        patch(wire, "/payload/objectType/implements", json!([]));
    });
    edit_model(&mut pool, TARGET_PACK, |wire| {
        patch(wire, "/payload/artifacts/0/artifactId", json!(TARGET));
    });
    let pack = pool
        .iter()
        .find(|a| a.artifact_id == TARGET_PACK)
        .expect("retained target pack");
    let hash = ArtifactRef::of(pack).expect("target pack digest").sha256;
    edit_artifact(&mut candidate, |wire| {
        patch(wire, "/payload/targetLayer/sha256", json!(hash));
    });
    let check = |target: &ArtifactEnvelope| {
        norn_checker::mapping::check_mapping_artifacts(
            std::slice::from_ref(&candidate),
            &[pool.as_slice(), std::slice::from_ref(target)].concat(),
            &BTreeSet::new(),
        )
        .iter()
        .any(|d| d.code == "core.composition.mapping_gap")
    };
    assert!(!check(&target));
    let changed = |path, value| {
        let mut target = target.clone();
        edit_artifact(&mut target, |wire| patch(wire, path, value));
        check(&target)
    };
    for scale in 0..=28 {
        assert_eq!(
            changed("/payload/objectType/properties/2/type/scale", json!(scale)),
            scale != 6
        );
    }
    for (path, value) in [
        (
            "/payload/objectType/properties/2/type/unit",
            json!({"system":"ucum","code":"kg"}),
        ),
        ("/payload/objectType/links/0/target", json!("fashion.Style")),
        ("/payload/objectType/links/0/cardinality/to", json!("many")),
    ] {
        assert!(changed(path, value), "{path}");
    }
}

fn check_temporal_source_records() {
    for (kind, valid, normalized, malformed) in [
        (
            "date",
            "2024-02-29",
            "2024-02-29",
            ["2026-02-29", "2026-13-01", "2026-01-01T00:00:00Z"],
        ),
        (
            "datetime",
            "2026-10-25T02:30:00+02:30",
            "2026-10-25T00:00:00Z",
            [
                "2026-02-29T00:00:00Z",
                "2026-10-25T00:00:00",
                "2026-10-25T00:00:00-00:00",
            ],
        ),
    ] {
        for required in [false, true] {
            let mut schema = ERP.schema();
            array(&mut schema, "/codeSets").retain(|set| {
                set.get("field").and_then(Value::as_str) != Some("custom_loyalty_tier")
            });
            let source = field(&mut schema, "Customer", "custom_loyalty_tier");
            patch(source, "/typeCandidate/type", json!(kind));
            patch(source, "/required", json!(required));

            let date = kind == "date";
            let expression = if date {
                "input.custom_loyalty_tier"
            } else if required {
                "timestamp(input.custom_loyalty_tier)"
            } else {
                "input.custom_loyalty_tier == null ? null : timestamp(input.custom_loyalty_tier ?? '')"
            };
            let mut payload = ERP.payload();
            patch(
                &mut payload,
                "/maps/0/properties/3/value",
                json!(expression),
            );
            let mut pool = models();
            edit_model(&mut pool, "party.Customer.entity", |wire| {
                let property = wire
                    .pointer_mut("/payload/objectType/properties/3")
                    .expect("loyalty tier");
                let ty = if date {
                    json!({"kind":"date"})
                } else {
                    json!({"kind":"timestamp","timezone":"utc"})
                };
                patch(property, "/type", ty);
                patch(property, "/constraints/nullable", json!(!required));
            });
            let compiled = ERP.compile(payload, &schema, pool);
            let ingest =
                |value: &Value| compiled.apply(&[customer("C-1", "Company", value)], &now());
            let check = |value, expected| {
                let record = ingest(&value).expect("temporal value maps");
                assert_eq!(
                    encoded(&record).pointer("/0/invocations/0/input/loyalty_tier"),
                    Some(&expected)
                );
            };
            for value in [valid, normalized] {
                check(json!(value), RuntimeValue::String(normalized.into()));
            }
            let parse_code = if date {
                codes::INVALID_RECORD
            } else {
                codes::EVALUATION_FAILED
            };
            for bad in malformed {
                assert_code(
                    &ingest(&json!(bad)).expect_err("invalid temporal value"),
                    parse_code,
                );
            }
            for (value, admits) in [(Value::Null, !required), (json!(""), date && !required)] {
                if admits {
                    check(value, RuntimeValue::Null);
                } else {
                    let code = if value.is_null() {
                        codes::INVALID_RECORD
                    } else {
                        parse_code
                    };
                    assert_code(
                        &ingest(&value).expect_err("invalid temporal sentinel"),
                        code,
                    );
                }
            }
        }
    }
}
