#![allow(clippy::expect_used, clippy::indexing_slicing, reason = "fixtures")]
use crate::{checker_fixture::check_set, ir_fixture as ir};
use norn_checker::lifecycle_writes::codes;
use norn_ir::ArtifactEnvelope;
use norn_ir::v2::core::{CoreProgram, Literal, Op};
use norn_ir::v2::ty::CoreType;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeMap;
const ITEMS: &str = "/payload/outputSchema/properties/facts/items";
const OUT_FACTS: &str = "/payload/graph/nodes/1/content/rules/0/out_facts";
fn patch_rule(
    index: usize,
    kind: &str,
    kinds: &[String],
    schemas: &serde_json::Map<String, Value>,
    fields: &[String],
) -> Value {
    let mut rule =
        ir::compiled_artifact(ir::GOVERNED_SCENARIO, "ledger.invoice.writer.rule").expect("rule");
    rule["artifactId"] = json!(format!("commerce.patch_target_{index}.rule"));
    rule["namespace"] = json!("commerce");
    rule["payload"]["ruleId"] = json!(format!("commerce.patch_target_{index}"));
    *rule.pointer_mut(ITEMS).expect("fact schema") = ir::closed_schema(
        json!({
            "op": { "type": "string", "enum": ["patch"] },
            "objectType": { "type": "string", "enum": kinds },
            "key": { "type": "string" },
            "patch": ir::closed_schema(Value::Object(schemas.clone()), &[])
        }),
        &["op", "objectType", "key"],
    );
    let mut program: CoreProgram =
        serde_json::from_value(rule.pointer(OUT_FACTS).expect("out_facts").clone())
            .expect("core program");
    let kind_ty = CoreType::Text {
        max_bytes: u32::try_from(kind.len()).expect("kind length"),
    };
    let (op_let, mut kind_let, mut key_let, mut int_let) = (
        program.body.lets[0].clone(),
        program.body.lets[1].clone(),
        program.body.lets[2].clone(),
        program.body.lets[3].clone(),
    );
    let text = |s: String| Op::Const {
        value: Literal::Text(s),
    };
    (kind_let.ty, kind_let.op) = (kind_ty.clone(), text(kind.to_owned()));
    key_let.op = text(index.to_string());
    int_let.op = Op::Const {
        value: Literal::Int(1),
    };
    let mut patch_let = program.body.lets[7].clone();
    patch_let.ty = CoreType::Record {
        members: fields
            .iter()
            .map(|n| (n.clone(), int_let.ty.clone()))
            .collect::<BTreeMap<_, _>>(),
    };
    patch_let.op = Op::Record {
        fields: fields.iter().map(|n| (n.clone(), int_let.id)).collect(),
    };
    let mut fact_let = program.body.lets[8].clone();
    if let CoreType::Record { members } = &mut fact_let.ty {
        members.insert("objectType".to_owned(), kind_ty);
        members.insert("patch".to_owned(), patch_let.ty.clone());
    }
    let mut list_let = program.body.lets[19].clone();
    list_let.ty = CoreType::List {
        elem: Box::new(fact_let.ty.clone()),
        max_len: 1,
    };
    list_let.op = Op::List {
        items: vec![fact_let.id],
    };
    program.body.result = list_let.id;
    program.body.lets = vec![
        op_let, kind_let, key_let, int_let, patch_let, fact_let, list_let,
    ];
    *rule.pointer_mut(OUT_FACTS).expect("out_facts") =
        serde_json::to_value(&program).expect("serialized core program");
    rule
}
#[test]
fn generated_literal_patch_sets_keep_errors_on_their_own_target() {
    crate::checker_fixture::hegel(64, |tc| {
        let mask = || crate::checker_fixture::ints(0_u8, 7);
        let masks = tc.draw(
            gs::vecs(norn_testkit::hegel::tuples!(mask(), mask()))
                .min_size(2)
                .max_size(3),
        );
        let kinds: Vec<_> = (0..masks.len())
            .map(|i| format!("example.Target{i}"))
            .collect();
        let (mut artifacts, mut schemas) = (Vec::new(), serde_json::Map::new());
        for (i, kind) in kinds.iter().enumerate() {
            let mut entity =
                ir::compiled_artifact(ir::PRINCIPAL_SCENARIO, "expense.Expense.entity")
                    .expect("entity");
            entity["artifactId"] = json!(format!("{kind}.entity"));
            entity["namespace"] = json!("example");
            entity["payload"]["objectType"]["name"] = json!(kind);
            let props = entity["payload"]["objectType"]["properties"]
                .as_array_mut()
                .expect("props");
            for name in (0_u8..3).map(|f| format!("p{i}_{f}")) {
                props.push(json!({"id":name,"type":{"kind":"integer"}}));
                schemas.insert(name, json!({"type":"integer"}));
            }
            artifacts.push(entity);
        }
        for (i, (own, wrong)) in masks.iter().enumerate() {
            let other = usize::from(i == 0);
            let set = |m: u8, at: usize| {
                (0_u8..3)
                    .filter(move |f| m & (1 << f) != 0)
                    .map(move |f| format!("p{at}_{f}"))
            };
            let fields: Vec<_> = set(*own, i).chain(set(*wrong, other)).collect();
            artifacts.push(patch_rule(i, &kinds[i], &kinds, &schemas, &fields));
        }
        let envelopes: Vec<ArtifactEnvelope> = artifacts
            .into_iter()
            .map(|v| serde_json::from_value(v).expect("envelope"))
            .collect();
        let findings = check_set(&envelopes, &[]);
        for (i, (kind, (_, wrong))) in kinds.iter().zip(&masks).enumerate() {
            let id = format!("commerce.patch_target_{i}.rule");
            let errors: Vec<_> = findings
                .iter()
                .filter(|d| d.artifact_id.as_deref() == Some(id.as_str()))
                .collect();
            assert_eq!(
                errors.len(),
                usize::from(*wrong != 0),
                "{kind}: {findings:?}"
            );
            assert!(
                errors
                    .iter()
                    .all(|d| d.message.contains(&format!("{kind:?}"))),
                "{kind}: {errors:?}"
            );
        }
        assert!(
            findings
                .iter()
                .all(|d| d.code == codes::INVALID_STORED_PROPERTY_WRITE),
            "{findings:?}"
        );
    });
}
