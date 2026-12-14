use crate::checker_fixture::check_set;
use crate::ir_fixture as ir;
use norn_checker::{
    Diagnostic, EntityArtifactSetContext, artifact_set::codes::INCOMPATIBLE_SCOPE,
    check_artifact_set_entity_model,
};
use norn_ir::ArtifactEnvelope;
use norn_ir::v2::core::{BinOp, Literal, Op};
use norn_ir::v2::ty::{CoreType, widest_decimal};
use norn_testkit::core_program::Program;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeSet;
const DIMENSIONS: [&str; 5] = [
    "orgId",
    "tenantId",
    "workspaceId",
    "environmentId",
    "businessUnitId",
];
type TestResult = Result<(), Box<dyn std::error::Error>>;
fn envelope(
    id: &str,
    kind: &str,
    scope: &Value,
    payload: Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let namespace = id.split('.').next().unwrap_or("retail");
    Ok(serde_json::from_value(
        ir::Envelope::draft(id, kind, namespace, id, "1.0.0")
            .scoped(scope.clone())
            .authored(None)
            .payload(payload),
    )?)
}
fn sku() -> Value {
    ir::entity(json!({
        "name": "retail.Sku",
        "properties": [ir::primitive_property("sku_code", "text")],
        "identity": [ir::object_type("primary", json!(["sku_code"]))]
    }))
}
fn extension() -> Value {
    ir::entity_extension(json!({
        "namespace": "acme", "target": "retail.Sku", "properties": [
            {"id": "acme__secret_tag", "type": {"kind": "text"}, "constraints": {"nullable": true}},
            {"id": "acme__secret_amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}, "default": "0.00"}
        ],
        "links": [ir::link("acme__secret_partner", "retail.Partner", "one", "many")]
    }))
}
fn partner() -> Value {
    ir::entity(json!({
        "name": "retail.Partner",
        "properties": [ir::primitive_property("code", "text")],
        "identity": [ir::object_type("primary", json!(["code"]))]
    }))
}
fn findings_for(findings: &[Diagnostic], artifact_id: &str) -> Vec<String> {
    findings
        .iter()
        .filter(|d| d.is_error() && d.artifact_id.as_deref() == Some(artifact_id))
        .map(|d| d.code.as_str().to_owned())
        .collect()
}
#[allow(
    clippy::indexing_slicing,
    reason = "the action fixture and its effect program are JSON objects"
)]
fn action(
    id: &str,
    scope: &Value,
    read: bool,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let mut payload = json!({
        "actionId": id, "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true,
        "outputSchema": ir::empty_schema(),
        "effectProgram": {
            "kind": "upsert_input_object", "objectKind": "retail.Sku", "objectIdField": "sku_code",
            "entityArtifactId": "retail.Sku.entity", "entityArtifactVersion": "1.0.0"
        },
        "writes": [{"entityKind": "retail.Sku", "change": "created"}]
    });
    if read {
        payload["inputSchema"] = ir::closed_schema(
            json!({
                "sku_code": {"type": "string"}, "partner_id": {"type": "string"}
            }),
            &["sku_code", "partner_id"],
        );
        payload["effectProgram"]["writeMode"] = json!({"kind": "create_only"});
        payload["slice"] = json!([
            {"name": "sku", "objectType": "retail.Sku",
                "key": {"property": {"from": "input", "property": "sku_code"}}},
            {"name": "partner", "objectType": "retail.Partner",
                "key": {"link": {"from": "sku", "link": "acme__secret_partner"}}},
            {"name": "partner_target", "objectType": "retail.Partner",
                "key": {"property": {"from": "input", "property": "partner_id"}}}
        ]);
        payload["aggregates"] = json!([{
            "name": "secret_total", "objectType": "retail.Sku", "maxItems": 100,
            "aggregate": {"kind": "sum", "property": "acme__secret_amount"}
        }]);
        payload["createLinks"] = json!([{
            "link": "acme__secret_partner", "targetType": "retail.Partner", "targetIdField": "partner_id"
        }]);
        let mut p = Program::default();
        let amount = CoreType::Decimal(Box::new(widest_decimal(2)));
        let sku = p.read(amount.clone(), "slice", &["sku"], "acme__secret_amount");
        let agg = p.read(amount.clone(), "aggregates", &[], "secret_total");
        let zero = p.bind(
            amount,
            Op::Const {
                value: Literal::Decimal(norn_ir::DecimalLiteral("0.00".into())),
            },
        );
        let a = p.binary(CoreType::Bool, BinOp::Ge, sku, zero);
        let b = p.binary(CoreType::Bool, BinOp::Ge, agg, zero);
        let result = p.binary(CoreType::Bool, BinOp::And, a, b);
        payload["preconditions"] = json!([p.finish(result)]);
    } else {
        payload["inputSchema"] = ir::closed_schema(
            json!({
                "sku_code": {"type": "string"}, "acme__secret_tag": {"type": "string"}
            }),
            &["sku_code"],
        );
        payload["writes"] = json!([
            {"entityKind": "retail.Sku", "change": "created"},
            {"entityKind": "retail.Sku", "change": "modified"}
        ]);
    }
    envelope(id, "action", scope, payload)
}
fn entity_dependencies_follow_scope_in_both_candidate_and_installed_layers(
    provider_scope: &str,
    consumer_scope: Option<&str>,
) -> TestResult {
    let prop = ir::primitive_property("code", "text");
    let cases = [
        (
            "retail.Sku.entity",
            sku(),
            "retail.Sub.entity",
            ir::entity(json!({"name": "retail.Sub", "extends": "retail.Sku"})),
        ),
        (
            "retail.Auditable.interface",
            ir::interface(ir::object_type("retail.Auditable", json!([prop]))),
            "retail.Impl.entity",
            ir::entity(
                json!({"name": "retail.Impl", "implements": ["retail.Auditable"], "properties": [prop]}),
            ),
        ),
        (
            "retail.Sku.entity",
            sku(),
            "acme.SkuExt.entity",
            extension(),
        ),
        (
            "retail.Shared.types",
            json!({"entityVersion": "2.0", "propertyTypes": [{"name": "retail.secret_code", "type": {"kind": "text"}}]}),
            "retail.Ref.entity",
            ir::entity(ir::object_type(
                "retail.Ref",
                json!([ir::property(
                    "code",
                    json!({"kind": "ref", "name": "retail.secret_code"})
                )]),
            )),
        ),
    ];
    let global = json!({});
    let partner = envelope("retail.Partner.entity", "entity", &global, partner())?;
    for (provider_id, provider, consumer_id, consumer) in cases {
        for dim in DIMENSIONS {
            let alpha = json!({(dim): provider_scope});
            let reader = consumer_scope.map_or_else(|| global.clone(), |v| json!({(dim):v}));
            let provider = envelope(provider_id, "entity", &alpha, provider.clone())?;
            {
                let scope = &reader;
                let admitted = consumer_scope == Some(provider_scope);
                let consumer = envelope(consumer_id, "entity", scope, consumer.clone())?;
                for (candidates, base) in [
                    (
                        vec![provider.clone(), consumer.clone()],
                        vec![partner.clone()],
                    ),
                    (
                        vec![consumer.clone()],
                        vec![partner.clone(), provider.clone()],
                    ),
                    (vec![provider], vec![partner.clone(), consumer]),
                ] {
                    let findings = check_artifact_set_entity_model(
                        &candidates,
                        &EntityArtifactSetContext {
                            registry: &BTreeSet::new(),
                            base: &base,
                            tenant: None,
                        },
                    );
                    let scope_error = findings_for(&findings, consumer_id)
                        .iter()
                        .any(|code| code == INCOMPATIBLE_SCOPE);
                    assert_eq!(
                        scope_error, !admitted,
                        "{consumer_id}: {dim} {scope}: {findings:#?}"
                    );
                }
            }
        }
    }
    Ok(())
}
fn actions_can_only_use_extension_members_in_their_scope(
    provider_scope: &str,
    consumer_scope: Option<&str>,
) -> TestResult {
    let global = json!({});
    let base = [
        envelope("retail.Sku.entity", "entity", &global, sku())?,
        envelope("retail.Partner.entity", "entity", &global, partner())?,
    ];
    for dim in DIMENSIONS {
        let alpha = json!({(dim): provider_scope});
        let reader = consumer_scope.map_or_else(|| global.clone(), |v| json!({(dim):v}));
        let extension = envelope("acme.SkuExt.entity", "entity", &alpha, extension())?;
        let installed = [base.as_slice(), std::slice::from_ref(&extension)].concat();
        {
            let scope = &reader;
            let admitted = consumer_scope == Some(provider_scope);
            for (id, read) in [("retail.read", true), ("retail.write", false)] {
                let action = action(id, scope, read)?;
                for findings in [
                    check_set(&[extension.clone(), action.clone()], &base),
                    check_set(&[action], &installed),
                ] {
                    let codes = findings_for(&findings, id);
                    assert_eq!(
                        codes.is_empty(),
                        admitted,
                        "{id}: {dim} {scope}: {findings:#?}"
                    );
                    if !admitted && !read {
                        assert!(
                            codes.iter().any(|code| code == INCOMPATIBLE_SCOPE),
                            "{findings:#?}"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}
#[test]
fn scope_visibility_matches_dimension_inclusion() {
    crate::checker_fixture::hegel(256, |tc| {
        let owner = tc.draw(gs::from_regex("[a-z]{1,10}"));
        let other = tc.draw(gs::optional(gs::from_regex("[a-z]{1,10}")));
        let same = tc.draw(gs::booleans());
        let reader = if same {
            Some(owner.as_str())
        } else {
            other.as_deref()
        };
        entity_dependencies_follow_scope_in_both_candidate_and_installed_layers(&owner, reader)
            .expect("property fixture");
        actions_can_only_use_extension_members_in_their_scope(&owner, reader)
            .expect("property fixture");
    });
}
