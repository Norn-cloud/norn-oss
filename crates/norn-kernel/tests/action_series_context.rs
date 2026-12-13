#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "focused generated-key action integration regression"
)]
//! Generated keys use prepared input and declared reads for both commit and replay.
use super::support::HookCell;
use crate::support::{
    core_len_gt_zero, core_read, core_trim_input, demo_scope, j, jv, main_turn, put_fact,
};
use norn_ir::{ActionRoot, ObjectTypeDef, RuntimeValue};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellCommit, CellHost, Command, FactEvent,
    FactKey, NamingSeriesInspectionRequest, TypeCatalog, commit_action,
};
use norn_testkit::cell_host::MemoryCell;
use serde_json::json;
type Cell = MemoryCell<FactEvent, JsonObject, JsonObject>;
fn values(value: serde_json::Value) -> JsonObject {
    serde_json::from_value(value).expect("test values")
}
fn types() -> Vec<ObjectTypeDef> {
    j(
        r#"[{"name":"test.Company","properties":[{"id":"code","type":{"kind":"text"}},{"id":"active","type":{"kind":"boolean"}}]},{"name":"test.NamedOrder","properties":[{"id":"name","type":{"kind":"text"}},{"id":"company","type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["name"],"namingSeries":{"pattern":"SO-{company}-{YYYY}-{#####}","timezone":"America/New_York","scopeFields":["company"],"resetPolicy":"year","gapPolicy":"gapless_within_commit"}}]}]"#,
    )
}
#[rustfmt::skip]
fn action() -> ActionRoot {
    jv(json!({"actionId":"test.named_order.create","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"properties":{"name":{"type":"string"},"company":{"type":"string"}},"required":["company"]},"outputSchema":{"type":"object","properties":{},"additionalProperties":false},"derive":[{"field":"company","expression":core_trim_input("company")}],"slice":[{"name":"company","objectType":"test.Company","key":{"property":{"from":"input","property":"company"}}}],"preconditions":[core_len_gt_zero("self","name"),core_read("slice",&["company"],"active",json!({"kind":"bool"}))],"writes":[{"entityKind":"test.NamedOrder","change":"created"}],"effectProgram":{"kind":"upsert_input_object","objectKind":"test.NamedOrder","objectIdField":"name","entityArtifactId":"test.NamedOrder.entity","entityArtifactVersion":"0.1.0","writeMode":{"kind":"create_only"}}}))
}
fn call(action: &ActionRoot) -> ActionCall<'_> {
    ActionCall {
        action,
        action_artifact_id: "test.named_order.create.action",
        action_version: "0.1.0",
        scope: demo_scope(),
        actor: "test:manager".to_owned(),
        approved_intent: None,
        input: values(json!({"company": " ACME "})),
        idempotency_key: "create-1".to_owned(),
        object_type: None,
        turn: main_turn("create-1-turn".to_owned(), 1_767_225_600_000),
        trace: None,
    }
}
struct AllowGenerated;
impl ActionAuthorizer for AllowGenerated {
    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if request.input.get("name") == Some(&RuntimeValue::from(request.target.key.as_str()))
            && request.input.get("company") == Some(&RuntimeValue::from("ACME"))
        {
            Ok(())
        } else {
            Err(ActionDenial::Invisible)
        }
    }
    fn can_inspect_naming_series(&self, _: &NamingSeriesInspectionRequest<'_>) -> bool {
        true
    }
    fn authorize_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if request.input.get("company") == Some(&RuntimeValue::from("ACME"))
            && request.input.get("name") == Some(&RuntimeValue::from("SO-ACME-2025-00001"))
        {
            Ok(())
        } else {
            Err(ActionDenial::Invisible)
        }
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}
fn set_company(cell: &mut Cell, active: bool) {
    let key = FactKey::new("test.Company", "ACME");
    let expected = cell.load(&key).expect("company state").version;
    let mut commit = CellCommit::empty();
    commit.writes.push(put_fact(
        key,
        expected,
        values(json!({"code": "ACME", "active": active})),
    ));
    cell.commit(commit).expect("company update");
}
#[test]
fn generated_create_uses_derived_slice_rechecks_replay_and_refuses_stale_slices() {
    norn_testkit::finite::check_property(1..=4, |request_id| {
        let definitions = types();
        let catalog = TypeCatalog::new(&definitions);
        let action = action();
        let mut invocation = call(&action);
        invocation.idempotency_key = format!("create-{request_id}");
        let mut cell = Cell::new(|command: &Command<JsonObject>| command.payload.clone());
        set_company(&mut cell, true);
        let ActionOutcome::Committed { record, .. } =
            commit_action(&mut cell, &catalog, &invocation, &AllowGenerated)
                .expect("generated create")
        else {
            panic!("expected a new commit")
        };
        assert_eq!(record.object.key, "SO-ACME-2025-00001");
        assert_eq!(record.input, invocation.input);
        assert_eq!(
            record.effective_input,
            Some(values(json!({
                "name": "SO-ACME-2025-00001",
                "company": "ACME"
            })))
        );
        assert_eq!(record.derived_values.len(), 1);
        assert_eq!(record.precondition_outcomes.len(), 2);
        set_company(&mut cell, false);
        let before_replay = cell.ledger().len();
        assert_eq!(
            commit_action(&mut cell, &catalog, &invocation, &AllowGenerated)
                .expect_err("current slice rejects replay")
                .code(),
            "action.precondition_failed"
        );
        assert_eq!(cell.ledger().len(), before_replay);
        set_company(&mut cell, true);
        let before_replay = cell.ledger().len();
        let ActionOutcome::Replayed { record: replayed } =
            commit_action(&mut cell, &catalog, &invocation, &AllowGenerated).expect("exact replay")
        else {
            panic!("expected replay")
        };
        assert_eq!(replayed, record);
        assert_eq!(cell.ledger().len(), before_replay);
        let mut fresh = Cell::new(|command: &Command<JsonObject>| command.payload.clone());
        set_company(&mut fresh, true);
        let mut host = HookCell::on_commit_once(fresh, |inner| set_company(inner, false));
        let before = host.cell().ledger().len();
        let refusal = commit_action(&mut host, &catalog, &invocation, &AllowGenerated)
            .expect_err("slice fact changed before commit");
        assert_eq!(refusal.code(), "action.precondition_stale_read");
        assert_eq!(host.cell().ledger().len(), before + 1);
        assert!(
            !host
                .cell()
                .load(&FactKey::new("test.NamedOrder", "SO-ACME-2025-00001"))
                .expect("numbered target")
                .exists()
        );
        set_company(host.cell_mut(), true);
        let outcome = commit_action(&mut host, &catalog, &invocation, &AllowGenerated)
            .expect("next successful call takes the first number");
        assert!(matches!(outcome, ActionOutcome::Committed { record, .. }
        if record.object.key == "SO-ACME-2025-00001"));
    });
}
