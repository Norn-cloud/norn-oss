#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test fixture and assertion helpers"
)]
//! End-to-end `SliceKey::Parameter` execution tests in `norn-kernel`:
//! - / PARAM-EXACT-1 / PARAM-BOUND-1 resolution (half-open effective windows,
//!   scope precedence fallthrough, supersession, explicit default, missing/gap
//!   refusal, equal-precedence & shadowed overlap refusal, wrong scope, malformed
//!   setting fact, read authorization concealment).
//! - COMPLETE-TAX receipt pin retention across later setting revisions and exact
//!   idempotent replay vs conflicting `effective_at` replay.
//! - Concurrent candidate edit (winning AND non-winning) and link-membership
//!   phantom mutations refused as stale precondition reads.
use crate::support::Cell;
use crate::support::{
    AllowAll as Allow, HookCell, add_link, array_schema, closed_schema, commit_links, core_cmp_dec,
    core_dec_ty, core_empty_list, core_prog, core_text_ty, demo_scope, fact_values, jv, main_turn,
    put_commit, rec, scalar_schema,
};
use norn_ir::{ActionRoot, Decimal, ObjectTypeDef, RuleRoot, RuntimeValue};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallRecord,
    ActionDenial, ActionOutcome, ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal,
    CellHost, DecisionBinding, FactKey, LinkKey, SynchronousRule, TypeCatalog, commit_action,
};
use serde_json::json;
use std::collections::BTreeMap;
const SETTING: &str = "billing.NumericSetting";
const REGISTRY: &str = "billing.SettingRegistry";
const INVOICE: &str = "billing.Invoice";
const JUNE: &str = "2026-06-01T00:00:00Z";
const JULY: &str = "2026-07-01T00:00:00Z";
const JUNE_END: &str = "2026-06-30T23:59:59.999999999Z";
fn new_cell() -> Cell {
    crate::support::new_cell().with_types(types())
}
fn decimal(text: &str) -> RuntimeValue {
    RuntimeValue::Number(Decimal::parse(text).expect("exact decimal"))
}
fn types() -> Vec<ObjectTypeDef> {
    serde_json::from_str(r#"[{"name":"billing.NumericSetting","properties":[{"id":"id","type":{"kind":"text"}},{"id":"setting_key","type":{"kind":"text"}},{"id":"value","type":{"kind":"decimal","scale":4}},{"id":"effective_from","type":{"kind":"timestamp","timezone":"utc"}},{"id":"effective_to","type":{"kind":"timestamp","timezone":"utc"},"constraints":{"nullable":true}},{"id":"review_state","type":{"kind":"text"}},{"id":"org_id","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"tenant_id","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"workspace_id","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"environment_id","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"business_unit_id","type":{"kind":"text"},"constraints":{"nullable":true}}],"identity":[{"name":"primary","properties":["id"]}]},{"name":"billing.SettingRegistry","properties":[{"id":"id","type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["id"]}],"links":[{"id":"settings","target":"billing.NumericSetting","cardinality":{"to":"many","from":"many"}}]},{"name":"billing.Invoice","properties":[{"id":"id","type":{"kind":"text"}},{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"posted"}]}},{"id":"net","type":{"kind":"decimal","scale":2}},{"id":"tax","type":{"kind":"decimal","scale":2}},{"id":"gross","type":{"kind":"decimal","scale":2}}],"identity":[{"name":"primary","properties":["id"]}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["posted"],"transitions":[{"id":"post","from":["draft"],"to":"posted"}]}]}]"#)
        .expect("typed entities")
}
fn action(optional_registry: bool) -> ActionRoot {
    let input = closed_schema(
        json!({"id":{"type":"string"},"registry_id":{"type":["string","null"]},"effective_at":{"type":"string"}}),
        if optional_registry {
            &["id", "effective_at"]
        } else {
            &["id", "registry_id", "effective_at"]
        },
    );
    jv(json!({
        "actionId":"billing.invoice.post","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,
        "inputSchema":input,"outputSchema":scalar_schema(&[]),
        "slice":[
            {"name":"registry","objectType":REGISTRY,"optional":optional_registry,"key":{"property":{"from":"input","property":"registry_id"}}},
            {"name":"settings","objectType":SETTING,"key":{"link":{"from":"registry","link":"settings"}}},
            {"name":"invoice","objectType":INVOICE,"key":{"property":{"from":"input","property":"id"}}},
            {"name":"tax","objectType":SETTING,"key":{"parameter":{"from":"settings","settingKey":"billing.vat_rate","effectiveAt":"effective_at",
                "precedence":[{"orgId":"org_demo","environmentId":"dev"},{"orgId":"org_demo"},{}]}}}
        ],
        "preconditions":[core_cmp_dec("slice", &["tax"], "value", 4, "ge", "0.0000")],
        "synchronousRule":{"artifactId":"billing.invoice.compute_tax.rule","version":"1.0.0"},
        "writes":[{"entityKind":INVOICE,"change":"modified"}],
        "effectProgram":{"kind":"fire_transition","objectKind":INVOICE,"objectIdField":"id","lifecycle":"status","transition":"post",
            "entityArtifactId":"billing.Invoice.entity","entityArtifactVersion":"1.0.0"}
    }))
}
fn tax_rule() -> SynchronousRule {
    let strings = ["id", "setting_key", "effective_from", "review_state"];
    let nullable = [
        "effective_to",
        "org_id",
        "tenant_id",
        "workspace_id",
        "environment_id",
        "business_unit_id",
    ];
    let mut fields = json!({"value":{"type":"number"}});
    for field in strings {
        fields[field] = json!({"type":"string"});
    }
    for field in nullable {
        fields[field] = json!({"type":["string","null"]});
    }
    let required = ["value"]
        .into_iter()
        .chain(strings)
        .chain(nullable)
        .collect::<Vec<_>>();
    let setting = closed_schema(fields, &required);
    let slice = closed_schema(
        json!({
            "registry":scalar_schema(&[("id","string")]),"settings":array_schema(setting.clone()),"tax":setting,
            "invoice":scalar_schema(&[("id","string"),("status","string"),("net","number"),("tax","number"),("gross","number")])
        }),
        &["registry", "settings", "invoice", "tax"],
    );
    let event = closed_schema(
        json!({
            "input":scalar_schema(&[("id","string"),("registry_id","string"),("effective_at","string")]),
            "actor":{"type":"string"},"operationId":{"type":"string"}
        }),
        &["input", "actor", "operationId"],
    );
    let facts = closed_schema(
        json!({
            "op":{"type":"string","enum":["set"]},"objectType":{"type":"string","enum":[INVOICE]},
            "key":{"type":"string"},"property":{"type":"string","enum":["tax","gross"]},"value":{"type":"number"}
        }),
        &["op", "objectType", "key", "property", "value"],
    );
    let empty = array_schema(scalar_schema(&[]));
    let (t64, d2, d4, d6) = (
        core_text_ty(),
        core_dec_ty(2),
        core_dec_ty(4),
        core_dec_ty(6),
    );
    let ft = json!({"kind":"record","members":{"key":t64,"objectType":t64,"op":t64,"property":t64,"value":d6}});
    #[rustfmt::skip]
    let facts_prog = core_prog(vec![json!({"id":0,"ty":t64,"op":{"kind":"read","path":{"alias":"slice","hops":["invoice"],"property":"id"}}}), json!({"id":1,"ty":d2,"op":{"kind":"read","path":{"alias":"slice","hops":["invoice"],"property":"net"}}}), json!({"id":2,"ty":d4,"op":{"kind":"read","path":{"alias":"slice","hops":["tax"],"property":"value"}}}), json!({"id":3,"ty":d6,"op":{"kind":"bin","fun":"mul","lhs":1,"rhs":2}}), json!({"id":4,"ty":d6,"op":{"kind":"bin","fun":"add","lhs":1,"rhs":3}}), json!({"id":5,"ty":t64,"op":{"kind":"const","value":{"kind":"text","value":"set"}}}), json!({"id":6,"ty":t64,"op":{"kind":"const","value":{"kind":"text","value":INVOICE}}}), json!({"id":7,"ty":t64,"op":{"kind":"const","value":{"kind":"text","value":"tax"}}}), json!({"id":8,"ty":t64,"op":{"kind":"const","value":{"kind":"text","value":"gross"}}}), json!({"id":9,"ty":ft,"op":{"kind":"record","fields":{"key":0,"objectType":6,"op":5,"property":7,"value":3}}}), json!({"id":10,"ty":ft,"op":{"kind":"record","fields":{"key":0,"objectType":6,"op":5,"property":8,"value":4}}}), json!({"id":11,"ty":{"kind":"list","elem":ft,"maxLen":2},"op":{"kind":"list","items":[9,10]}})], 11);
    let root: RuleRoot = jv(json!({
        "ruleVersion":"2.0","ruleId":"billing.invoice.compute_tax","contract":"decide","scopeRequired":["orgId","environmentId"],
        "inputSchema":closed_schema(json!({"slice":slice,"event":event}), &["slice","event"]),
        "outputSchema":closed_schema(json!({"facts":array_schema(facts),"commands":empty,"timers":empty}), &["facts","commands","timers"]),
        "graph":{"contentType":"application/vnd.gorules.decision","nodes":[
            {"id":"in","type":"inputNode","name":"input"},
            {"id":"x","type":"expressionNode","name":"compute","content":{"expressions":[
                {"id":"facts","key":"facts","value":facts_prog},
                {"id":"commands","key":"commands","value":core_empty_list()}, {"id":"timers","key":"timers","value":core_empty_list()}
            ]}},
            {"id":"out","type":"outputNode","name":"output"}],
            "edges":[{"id":"a","sourceId":"in","targetId":"x"},{"id":"b","sourceId":"x","targetId":"out"}]}
    }));
    SynchronousRule::admit(
        norn_ir::ActionRuleRef {
            artifact_id: "billing.invoice.compute_tax.rule".into(),
            version: "1.0.0".into(),
        },
        &root,
        &BTreeMap::new(),
        DecisionBinding {
            profile_id: norn_expr::CHECKER_PROFILE.into(),
            environment_hash: "test-env".into(),
        },
    )
    .expect("admitted tax rule")
}
struct DenySettingType;
impl ActionAuthorizer for DenySettingType {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        if request.object_type.as_str() == "billing.NumericSetting" {
            Err(ActionDenial::Invisible)
        } else {
            Ok(())
        }
    }
}
fn put(store: &mut Cell, key: FactKey, values: JsonObject) {
    let expected = store.load(&key).expect("load").version;
    store
        .commit(put_commit(key, expected, values))
        .expect("seed fact");
}
fn link(store: &mut Cell, source: FactKey, link_name: &str, target: FactKey) {
    let key = LinkKey::new(source, link_name, target);
    let expected = store.load_link(&key).expect("load link").version;
    store
        .commit(commit_links(vec![add_link(
            key,
            expected,
            JsonObject::new(),
        )]))
        .expect("seed link");
}
fn request<'a>(action: &'a ActionRoot, id: &str, at: &str) -> ActionCall<'a> {
    ActionCall {
        action,
        action_artifact_id: "billing.invoice.post.action",
        action_version: "1.0.0",
        scope: demo_scope(),
        actor: "billing:clerk".into(),
        approved_intent: None,
        input: rec(json!({"id":id,"registry_id":"main","effective_at":at})),
        idempotency_key: id.into(),
        object_type: None,
        turn: main_turn(id, 10_000),
        trace: None,
    }
}
fn setting(
    store: &mut Cell,
    id: &str,
    rate: &str,
    from: &str,
    to: Option<&str>,
    review: &str,
) -> FactKey {
    let key = FactKey::new(SETTING, id);
    let mut values = rec(
        json!({"id":id,"setting_key":"billing.vat_rate","effective_from":from,"effective_to":to,
        "review_state":review,"org_id":"org_demo","environment_id":"dev","tenant_id":null,"workspace_id":null,"business_unit_id":null}),
    );
    values.insert("value".into(), decimal(rate));
    put(store, key.clone(), values);
    key
}
fn seeded(invoices: &[&str]) -> Cell {
    let mut store = new_cell();
    let registry = FactKey::new(REGISTRY, "main");
    put(&mut store, registry.clone(), rec(json!({"id":"main"})));
    for (id, rate, from, to) in [
        ("june", "0.10", JUNE, Some(JULY)),
        ("july", "0.12", JULY, None),
    ] {
        let key = setting(&mut store, id, rate, from, to, "approved");
        link(&mut store, registry.clone(), "settings", key);
    }
    for id in invoices {
        put(
            &mut store,
            FactKey::new(INVOICE, *id),
            rec(json!({"id":id,"status":"draft","net":100,"tax":0,"gross":0})),
        );
    }
    store
}
#[test]
fn parameter_windows_pin_exact_tax_and_survive_revisions() {
    norn_testkit::finite::check_property([JUNE, "2026-06-15T12:00:00Z", JUNE_END], |instant| {
        let types = types();
        let rules = [tax_rule()];
        let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
        let action = action(false);
        let mut store = seeded(&["before", "boundary"]);
        let mut records = Vec::new();
        for (id, at, selected, tax, gross) in [
            ("before", instant, "june", "10", "110"),
            ("boundary", JULY, "july", "12", "112"),
        ] {
            let call = request(&action, id, at);
            let ActionOutcome::Committed { record, .. } =
                commit_action(&mut store, &catalog, &call, &Allow).unwrap()
            else {
                panic!("parameterized action must commit")
            };
            let values = fact_values(&store, &FactKey::new(INVOICE, id));
            assert_eq!(values["status"].as_str(), Some("posted"));
            assert_eq!(
                (&values["tax"], &values["gross"]),
                (&decimal(tax), &decimal(gross))
            );
            let [pin] = record.parameter_pins.as_slice() else {
                panic!("one parameter pin")
            };
            assert_eq!(
                (
                    pin.entry.as_str(),
                    pin.setting_key.as_str(),
                    pin.effective_at.as_str()
                ),
                ("tax", "billing.vat_rate", at)
            );
            assert_eq!(
                (pin.setting.clone(), pin.version),
                (FactKey::new(SETTING, selected), 1)
            );
            assert!(pin.digest.starts_with("sha256:"));
            records.push((call, record));
        }
        assert_ne!(
            records[0].1.parameter_pins[0].digest,
            records[1].1.parameter_pins[0].digest
        );
        setting(&mut store, "june", "0.15", JUNE, Some(JULY), "superseded");
        setting(&mut store, "july", "0.20", JULY, None, "active");
        for (call, record) in records {
            let key = FactKey::new(
                ACTION_CALL_TYPE,
                format!("billing.invoice.post/{}", call.idempotency_key),
            );
            assert_eq!(
                ActionCallRecord::from_values(&fact_values(&store, &key))
                    .unwrap()
                    .parameter_pins,
                record.parameter_pins
            );
            assert_eq!(
                commit_action(&mut store, &catalog, &call, &Allow).unwrap(),
                ActionOutcome::Replayed { record }
            );
        }
        assert!(matches!(
            commit_action(
                &mut store,
                &catalog,
                &request(&action, "before", JULY),
                &Allow
            ),
            Err(ActionRefusal::IdempotencyConflict { .. })
        ));
    });
}
#[test]
fn parameter_resolution_fences_candidate_edits_and_phantom_links() {
    let types = types();
    let rules = [tax_rule()];
    let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
    let action = action(false);
    let call = request(&action, "raced", JUNE_END);
    norn_testkit::finite::check_property([false, true], |phantom| {
        let mut host = HookCell::on_commit_once(seeded(&["raced"]), move |store| {
            let key = setting(
                store,
                if phantom { "phantom" } else { "july" },
                "0.14",
                JUNE,
                None,
                "approved",
            );
            if phantom {
                link(store, FactKey::new(REGISTRY, "main"), "settings", key);
            }
        });
        let (expected, role) = if phantom {
            (FactKey::new(REGISTRY, "main"), Some("settings"))
        } else {
            (FactKey::new(SETTING, "july"), None)
        };
        let refused = commit_action(&mut host, &catalog, &call, &Allow);
        assert!(
            matches!(&refused, Err(ActionRefusal::StalePreconditionRead {key,link}) if *key == expected && link.as_deref() == role)
        );
        assert_eq!(
            fact_values(&*host.cell(), &FactKey::new(INVOICE, "raced"))["status"].as_str(),
            Some("draft")
        );
    });
}
#[test]
fn omitted_parent_keeps_type_authorization_and_intent_binds_parameter_version() {
    norn_testkit::finite::check_property(["a", "actor-42", "tenant:other", "é"], |invoice| {
        let types = types();
        let rules = [tax_rule()];
        let catalog = TypeCatalog::new(&types).with_action_rules(&rules);
        let parented = action(true);
        let mut call = request(&parented, invoice, JUNE_END);
        call.input.remove("registry_id");
        assert!(matches!(
            commit_action(&mut seeded(&[invoice]), &catalog, &call, &DenySettingType),
            Err(ActionRefusal::TargetNotFound)
        ));
        let action = action(false);
        let mut store = seeded(&["approved"]);
        let mut call = request(&action, "approved", JUNE_END);
        crate::support::grant(&store, &catalog, &mut call, &Allow);
        setting(&mut store, "june", "0.10", JUNE, Some(JULY), "approved");
        let result = commit_action(&mut store, &catalog, &call, &Allow);
        assert!(matches!(result, Err(ActionRefusal::ApprovedIntentChanged)));
        assert_eq!(
            fact_values(&store, &FactKey::new(INVOICE, "approved"))["tax"],
            decimal("0")
        );
    });
}
