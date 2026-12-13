#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test fixture and assertion helpers"
)]
//! aggregate inputs fold over a predicate read during action
//! preparation, and the commit's read-set recheck keeps the fold valid.
use super::support::HookCell;
use crate::support::{core_cmp_dec, core_cmp_int, demo_scope, j, jv, main_turn, put_fact};
use norn_ir::{ActionRoot, ObjectTypeDef};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellCommit, CellHost, Command, FactEvent,
    FactKey, TypeCatalog, commit_action,
};
use norn_testkit::cell_host::MemoryCell;
use serde_json::{Value, json};
type Cell = MemoryCell<FactEvent, JsonObject, JsonObject>;
fn object(value: Value) -> JsonObject {
    serde_json::from_value(value).expect("exact fixture object")
}
fn types() -> Vec<ObjectTypeDef> {
    j(
        r#"[{"name":"books.Entry","properties":[{"id":"account","type":{"kind":"text"}},{"id":"booked_on","type":{"kind":"date"}},{"id":"amount","type":{"kind":"decimal","scale":2,"additivity":{"kind":"additive"}}}]},{"name":"books.Spend","properties":[{"id":"code","type":{"kind":"text"}},{"id":"account","type":{"kind":"text"}}]}]"#,
    )
}
#[rustfmt::skip]
fn action(end_inclusive: bool, max_items: u32, preconditions: &[Value]) -> ActionRoot {
    let w = json!({"property":"booked_on","start":"from","end":"to","startInclusive":true,"endInclusive":end_inclusive});
    jv(json!({"actionId":"books.spend.create","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,
        "inputSchema":{"type":"object","additionalProperties":false,"properties":{"code":{"type":"string"},"account":{"type":"string"},"from":{"type":"string"},"to":{"type":"string"}},"required":["code","account","from","to"]},
        "outputSchema":{"type":"object","properties":{},"additionalProperties":false},
        "aggregates":[{"name":"total","objectType":"books.Entry","filter":{"account":"account"},"window":w,"aggregate":{"kind":"sum","property":"amount"},"maxItems":max_items},{"name":"entries","objectType":"books.Entry","filter":{"account":"account"},"window":w,"aggregate":{"kind":"count"},"maxItems":max_items}],
        "preconditions":preconditions,"writes":[{"entityKind":"books.Spend","change":"created"}],
        "effectProgram":{"kind":"upsert_input_object","objectKind":"books.Spend","objectIdField":"code","entityArtifactId":"books.Spend.entity","entityArtifactVersion":"0.1.0","writeMode":{"kind":"create_only"}}}))
}
fn call<'a>(action: &'a ActionRoot, code: &str) -> ActionCall<'a> {
    ActionCall {
        action,
        action_artifact_id: "books.spend.create.action",
        action_version: "0.1.0",
        scope: demo_scope(),
        actor: "books:clerk".into(),
        approved_intent: None,
        input: object(json!({"code":code,"account":"A","from":"2026-11-01","to":"2026-11-30"})),
        idempotency_key: format!("spend-{code}"),
        object_type: None,
        turn: main_turn(format!("spend-{code}-turn"), 1000),
        trace: None,
    }
}
struct Authorizer(Option<&'static str>);
impl ActionAuthorizer for Authorizer {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read(&self, r: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if self.0 == Some(r.target.key.as_str()) {
            Err(ActionDenial::Invisible)
        } else {
            Ok(())
        }
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}
const ALLOW: Authorizer = Authorizer(None);
fn put(cell: &mut Cell, id: &str, values: Value) {
    let key = FactKey::new("books.Entry", id);
    let mut commit = CellCommit::empty();
    commit.writes.push(put_fact(
        key.clone(),
        cell.load(&key).expect("v").version,
        object(values),
    ));
    cell.commit(commit).expect("seed");
}
fn entries() -> Cell {
    let mut cell = Cell::new(|c: &Command<JsonObject>| c.payload.clone()).with_types(types());
    for (id, acc, on, amt) in [
        ("E1", "A", "2026-11-01", json!(10.00)),
        ("E2", "A", "2026-11-15", json!(25.25)),
        ("E3", "A", "2026-11-30", json!(99.99)),
        ("E4", "B", "2026-11-10", json!(5.00)),
        ("E5", "A", "2026-10-31", json!(1.00)),
    ] {
        put(
            &mut cell,
            id,
            json!({"account":acc,"booked_on":on,"amount":amt}),
        );
    }
    cell
}
fn spend_exists(cell: &Cell, code: &str) -> bool {
    cell.load(&FactKey::new("books.Spend", code))
        .expect("s")
        .exists()
}
#[test]
fn aggregate_edges_bounds_visibility_and_concurrency_table() {
    norn_testkit::finite::check_property(4..=12, |limit| {
        let types = types();
        let catalog = TypeCatalog::new(&types);
        let mut cell = entries();
        let total_35 = core_cmp_dec("aggregates", &[], "total", 2, "eq", "35.25");
        let total_135 = core_cmp_dec("aggregates", &[], "total", 2, "eq", "135.24");
        let entries_2 = core_cmp_int("aggregates", &[], "entries", "eq", 2);
        let entries_3 = core_cmp_int("aggregates", &[], "entries", "eq", 3);
        let entries_ge0 = core_cmp_int("aggregates", &[], "entries", "ge", 0);
        for (inc, pre, code, want_err) in [
            (false, vec![total_35.clone(), entries_2], "S1", None),
            (true, vec![total_135.clone(), entries_3], "S2", None),
            (
                false,
                vec![total_135],
                "S3",
                Some("action.precondition_failed"),
            ),
        ] {
            let act = action(inc, 10, &pre);
            let res = commit_action(&mut cell, &catalog, &call(&act, code), &ALLOW);
            match want_err {
                None => assert!(matches!(res.expect(code), ActionOutcome::Committed { .. })),
                Some(err) => assert_eq!(res.expect_err(code).code(), err),
            }
            assert_eq!(spend_exists(&cell, code), want_err.is_none());
        }
        let bounded = action(false, 1, std::slice::from_ref(&entries_ge0));
        let open = action(false, limit, std::slice::from_ref(&entries_ge0));
        let mut big = entries();
        let pad = "x".repeat(100_000);
        for id in ["E1", "E2", "E3"] {
            put(
                &mut big,
                id,
                json!({"account": "A", "booked_on": "2026-11-05", "amount": 1.00, "note": pad}),
            );
        }
        let hidden = Authorizer(Some("E2"));
        for (mut c, act, auth, err) in [
            (
                entries(),
                &bounded,
                &ALLOW,
                "action.aggregate_bound_exceeded",
            ),
            (big, &open, &ALLOW, "action.aggregate_bytes_exceeded"),
            (entries(), &open, &hidden, "action.target_not_found"),
        ] {
            assert_eq!(
                commit_action(&mut c, &catalog, &call(act, "S1"), auth)
                    .expect_err(err)
                    .code(),
                err
            );
            assert!(!spend_exists(&c, "S1"));
        }
        let exact = action(false, limit, std::slice::from_ref(&total_35));
        for (date, stale) in [("2026-11-20", true), ("2026-12-20", false)] {
            let mut h = HookCell::on_commit_once(entries(), move |c| {
                put(
                    c,
                    "E9",
                    json!({"account": "A", "booked_on": date, "amount": 1.00}),
                );
            });
            let res = commit_action(&mut h, &catalog, &call(&exact, "S1"), &ALLOW);
            if stale {
                assert_eq!(res.expect_err(date).code(), "action.aggregate_stale_read");
            } else {
                res.expect(date);
            }
            assert_eq!(spend_exists(&h.cell(), "S1"), !stale);
        }
        let mut no_pred = HookCell::without_predicates(entries());
        assert_eq!(
            commit_action(&mut no_pred, &catalog, &call(&open, "S1"), &ALLOW)
                .expect_err("no pred")
                .code(),
            "action.target_not_found"
        );
    });
}
