#![cfg(not(target_arch = "wasm32"))]
pub(super) use crate::cell_fixture::demo_scope;
use norn_api::authz::{AccessRequest, Authorizer, read_denied};
use norn_api::refusal::Refusal;
use norn_cell::flow_run::RunStarter;
use norn_kernel::{
    ActionAuthzRequest as Act, ActionDenial, ActionReadAuthzRequest as Read,
    ActionReadTypeAuthzRequest as ReadType,
};
pub(super) fn refused(Refusal { code, message, .. }: Refusal) -> Box<dyn std::error::Error> {
    format!("{code}: {message}").into()
}
pub(super) struct Floor;
impl Authorizer for Floor {
    fn authorize(&self, r: &AccessRequest<'_>) -> Result<(), Refusal> {
        r.actor.map(|_| ()).ok_or_else(read_denied)
    }
    fn action(&self, _: &Act<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn action_read(&self, _: &Read<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn action_read_type(&self, _: &ReadType<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn verified_principal(&self, actor: &str) -> Option<RunStarter> {
        Some(RunStarter {
            accountable_person: Some(actor.to_owned()),
            subject: actor.to_owned(),
            actor_kind: "user".into(),
            roles: vec!["picker".into()],
            role_table: "stock.floor".into(),
        })
    }
}
#[cfg(feature = "datafusion")]
mod declassify {
    use super::super::cell_fixture::{demo_query, dev_host, put_row, retained, writes};
    use super::super::query_support::governed::GovernedCommit as _;
    use super::demo_scope;
    use hegel::generators as gs;
    use norn_api::{
        authz::{AccessRequest, Authorizer, ReadRequest},
        refusal::Refusal,
    };
    use norn_cell::{HostStore, engine::NativeEngine};
    use norn_ir::ArtifactEnvelope;
    use serde_json::{Value, json};
    const SCOPE: &str = "org_demo/dev";
    #[derive(Clone, Copy)]
    struct Grants([[bool; 3]; 2]);
    impl Grants {
        fn of(self, a: &str) -> [bool; 3] {
            let [first, second] = self.0;
            if a == "b" { second } else { first }
        }
    }
    impl Authorizer for Grants {
        fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
            if request.access.resource().id == "hidden" {
                return Err(norn_api::authz::read_denied());
            }
            Ok(())
        }
        fn reveal(&self, a: &str, m: &str) -> bool {
            let [rev, _, _] = self.of(a);
            rev && m == "pii.salary"
        }
        fn declassify(&self, a: &str, m: &str) -> bool {
            let [_, band, whole] = self.of(a);
            (band && m == "pii.salary/band") || (whole && m == "pii.salary")
        }
    }
    fn open_view(
        host: &norn_api::host::DevHost<NativeEngine>,
        actor: &str,
        limit: Option<u32>,
    ) -> Result<norn_api::view_routes::opening::NornRevealedView, Refusal> {
        let view = limit.map_or_else(
            || json!({"viewId": "hr.v"}),
            |limit| json!({"viewId": "hr.v", "limit": limit}),
        );
        let key = format!("{limit:?}");
        let body = json!({"views": [view], "purpose": "review", "idempotencyKey": key});
        let mut opened = norn_api::view_routes::opening::reveal_views(
            host,
            (&demo_query(), Some(actor)),
            &body.to_string(),
            &super::super::hosted_read::Mapping,
        )?;
        opened
            .views
            .pop()
            .ok_or_else(|| Refusal::invalid("no view"))
    }
    fn hr_docs(purpose: &str, raw_use: u8) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        let mut docs: Vec<Value> =
            serde_json::from_str(include_str!("fixtures/v2_hr_declassify.json"))?;
        let v = docs
            .get_mut(1)
            .and_then(|d| d.pointer_mut("/payload/extensions/norn.v2~11.0.0/views/0"))
            .ok_or("v")?;
        let rule = v.pointer_mut("/select/1/value/rule").ok_or("rule")?;
        if let Some(obj) = rule.as_object_mut() {
            obj.insert("ruleId".into(), json!(format!("hr.{purpose}")));
        }
        if let Some(slot) = rule.pointer_mut("/program/body/lets/3/op/rule") {
            *slot = json!(format!("pii.salary/{purpose}"));
        }
        if raw_use == 1 {
            let sal = json!({"name": "salary", "ty": {"kind": "int", "lo": 0, "hi": 1_000_000}, "value": {"kind": "field", "path": {"property": "salary"}}});
            v.get_mut("select")
                .and_then(Value::as_array_mut)
                .ok_or("s")?
                .push(sal);
        } else if raw_use == 2 {
            let mut rf = v.pointer("/select/1/value/rule").ok_or("rf")?.clone();
            if let Some(obj) = rf.as_object_mut() {
                obj.insert("ruleId".into(), json!("hr.raw_filter"));
            }
            rf.pointer_mut("/program/body/lets")
                .and_then(Value::as_array_mut)
                .ok_or("l")?
                .pop();
            if let Some(res) = rf.pointer_mut("/program/body/result") {
                *res = json!(2);
            }
            if let Some(obj) = v.as_object_mut() {
                obj.insert("filter".into(), rf);
            }
        } else if raw_use == 3
            && let Some(obj) = v.as_object_mut()
        {
            obj.insert("groupBy".into(), json!(["salary"]));
        }
        Ok(docs)
    }
    #[test]
    fn selective_views_rank_the_last_visible_match_across_the_scan_boundary()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut docs = hr_docs("band", 2)?;
        let columns = docs
            .get_mut(1)
            .and_then(|d| d.pointer_mut("/payload/extensions/norn.v2~11.0.0/views/0/select"))
            .and_then(Value::as_array_mut)
            .ok_or("missing select")?;
        columns.push(
            json!({"name":"salary", "ty":{"kind":"int","lo":0,"hi":1_000_000},
            "value":{"kind":"field","path":{"property":"salary"}}}),
        );
        let arts: Vec<ArtifactEnvelope> = serde_json::from_value(docs.clone().into())?;
        let model = norn_api::kernel_set::kernel_model(&arts).map_err(|e| format!("{e:?}"))?;
        let inst = retained(serde_json::to_string(&docs)?, "hr-v1", 1);
        for count in [9_999_u64, 10_000, 10_001] {
            let mut store = HostStore::provision_definitions(
                NativeEngine::open_in_memory()?,
                model.clone(),
                &inst,
                SCOPE,
            )?;
            let mut rows = (1..=count)
                .map(|id| {
                    let (dept, salary) = if id == count {
                        ("alpha", 120_000_i64)
                    } else if id == 1 {
                        ("zulu", 100_000)
                    } else if id == count.saturating_sub(1) {
                        ("zulu", 110_000)
                    } else {
                        ("aardvark", 99_999)
                    };
                    put_row(
                        "hr.Employee",
                        &format!("e{id:05}"),
                        [("dept", dept.into()), ("salary", salary.into())],
                    )
                })
                .collect::<Vec<_>>();
            rows.push(put_row(
                "hr.Employee",
                "hidden",
                [("dept", "aaa".into()), ("salary", 125_000_i64.into())],
            ));
            for (batch, chunk) in rows.chunks(500).enumerate() {
                store.commit(&writes(
                    SCOPE.into(),
                    u64::try_from(batch)?.saturating_add(2),
                    chunk.to_vec(),
                ))?;
            }
            let host = dev_host(
                store,
                demo_scope(),
                Grants([[true, false, false], [false; 3]]),
            )?;
            let run = |actor, limit| open_view(&host, actor, Some(limit));
            let winner = json!({"dept":"alpha","high":true,"salary":120_000});
            let answer = run("a", 1).map_err(super::refused)?;
            assert_eq!(
                serde_json::to_value(answer.rows)?,
                json!([winner]),
                "{count}"
            );
            let tied = run("a", 2).map_err(super::refused)?;
            assert_eq!(
                serde_json::to_value(tied.rows)?,
                json!([winner, {"dept":"zulu","high":true,"salary":100_000}]),
                "{count}"
            );
            assert!(run("b", 1).is_err_and(|error| error.code == "view.withheld"));
        }
        Ok(())
    }

    #[test]
    fn decisions_use_the_same_disclosure_boundary_as_views()
    -> Result<(), Box<dyn std::error::Error>> {
        decide_over_periods(true)?;
        decide_over_periods(false)
    }

    fn decide_over_periods(marked: bool) -> Result<(), Box<dyn std::error::Error>> {
        let mut docs: Vec<Value> = serde_json::from_str(
            &serde_json::to_string(&hr_docs("band", 0)?)?.replace("\"salary\"", "\"period\""),
        )?;
        for path in [
            "/payload/objectType/properties/1",
            "/payload/extensions/norn.v2~11.0.0/object/properties/period",
        ] {
            let property = docs
                .get_mut(1)
                .and_then(|document| document.pointer_mut(path))
                .and_then(Value::as_object_mut)
                .ok_or("period")?;
            if !marked {
                property.remove("markings");
            }
        }
        let view = docs
            .get_mut(1)
            .and_then(|d| d.pointer_mut("/payload/extensions/norn.v2~11.0.0/views/0"))
            .ok_or("view")?;
        view["groupBy"] = json!(["period"]);
        view["orderBy"] = json!([{"column":"bucket","direction":"desc"}]);
        view["select"] = json!([
            {"name":"bucket","ty":{"kind":"int","lo":0,"hi":1_000_000},"value":{"kind":"field","path":{"property":"period"}}},
            {"name":"n","ty":{"kind":"int","lo":0,"hi":9_007_199_254_740_991_i64},"value":{"kind":"aggregate","fun":"count"}}
        ]);
        let arts: Vec<ArtifactEnvelope> = serde_json::from_value(docs.clone().into())?;
        let model = norn_api::kernel_set::kernel_model(&arts).map_err(|e| format!("{e:?}"))?;
        let inst = retained(serde_json::to_string(&docs)?, "bucket-v1", 1);
        let mut store =
            HostStore::provision_definitions(NativeEngine::open_in_memory()?, model, &inst, SCOPE)?;
        let rows = (1_i64..=5)
            .map(|p| {
                put_row(
                    "hr.Employee",
                    &format!("e{p}"),
                    [("dept", "eng".into()), ("period", p.into())],
                )
            })
            .collect();
        store.commit(&writes(SCOPE.into(), 2, rows))?;
        let host = dev_host(
            store,
            demo_scope(),
            Grants([[true, false, false], [false; 3]]),
        )?;
        let query = demo_query();
        let body=json!({"population":"hr.Employee","count":"n","period":"bucket","through":5,"historyBlocks":5,"horizon":1,
            "maxMae":0,"minCoverageBps":10000,"capacityPerUnit":1,"unitCost":1,"changeCost":0,"maxCost":1,
            "current":[0],"committed":[null],"alternatives":[[0],[1]]}).to_string();
        let run = |actor| {
            norn_api::view_routes::query_decision(
                &host,
                (&query, Some(actor)),
                "hr.v",
                &body,
                &super::super::hosted_read::Mapping,
            )
        };
        if marked {
            for actor in ["a", "b"] {
                let refused = run(actor)
                    .err()
                    .map(|error| (error.code, error.explanation));
                assert!(refused.is_some_and(|(code, reason)| {
                    code == "view.withheld" && reason.ends_with("a plan or goal can't use it.")
                }));
            }
            return Ok(());
        }
        let answer = run("a").map_err(super::refused)?;
        assert_eq!(
            answer.pointer("/forecast/frontier/0/index"),
            Some(&json!(1))
        );
        assert_eq!(run("a").map_err(super::refused)?, answer);
        Ok(())
    }

    #[hegel::test(crate::hegel_cases(8))]
    fn a_view_answers_iff_reveal_or_a_granted_declassify_covers_every_salary_read(
        tc: hegel::TestCase,
    ) {
        let g = Grants(std::array::from_fn(|_| {
            std::array::from_fn(|_| tc.draw(gs::booleans()))
        }));
        let (export, raw) = (tc.draw(gs::booleans()), tc.draw(crate::ints::<u8>(0, 3)));
        let [s0, s1]: [i64; 2] = std::array::from_fn(|_| tc.draw(crate::ints(0, 1_000_000)));
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            let docs = hr_docs(if export { "export" } else { "band" }, raw)?;
            let arts: Vec<ArtifactEnvelope> = serde_json::from_value(docs.clone().into())?;
            let model = norn_api::kernel_set::kernel_model(&arts).map_err(|e| format!("{e:?}"))?;
            let inst = retained(serde_json::to_string(&docs)?, "hr-v1", 1);
            let eng = NativeEngine::open_in_memory()?;
            let mut st = HostStore::provision_definitions(eng, model, &inst, SCOPE)?;
            let ppl = [("e1", "eng", s0), ("e2", "sales", s1)];
            let rows = ppl
                .map(|(k, d, s)| {
                    put_row("hr.Employee", k, [("dept", d.into()), ("salary", s.into())])
                })
                .into();
            st.commit(&writes(SCOPE.into(), 2, rows))?;
            let (host, q, m) = (
                dev_host(st, demo_scope(), g)?,
                demo_query(),
                &super::super::hosted_read::Mapping,
            );
            let before = host.verified_head().map_err(super::refused)?.commits;
            let mut openings = 0_u64;
            for actor in ["a", "b", "a"] {
                let [rev, band, whole] = g.of(actor);
                let declared = whole || (band && !export);
                let ok = rev || (raw == 0 && declared);
                let row = |(_, dept, salary): (&str, &str, i64), high: bool, own: bool| {
                    let mut row = serde_json::Map::new();
                    row.insert("dept".into(), json!(dept));
                    if high {
                        row.insert("high".into(), json!(salary >= 100_000));
                    }
                    if own {
                        row.insert("salary".into(), json!(salary));
                    }
                    row
                };
                match norn_api::view_routes::query_view(
                    &host.reads(),
                    (&q, Some(actor)),
                    "hr.v",
                    None,
                    m,
                ) {
                    Ok(read) => {
                        assert!(raw < 2, "{actor} read rows a salary decides");
                        let shown = ppl.map(|person| row(person, declared, false));
                        assert_eq!(read.rows, shown.to_vec());
                        let mut closed = Vec::new();
                        if !declared {
                            closed.push("high".to_owned());
                        }
                        if raw == 1 {
                            closed.push("salary".to_owned());
                        }
                        assert_eq!(read.revealable, rev && !closed.is_empty());
                        assert_eq!(read.withheld, closed);
                    }
                    Err(refusal) => {
                        let code = if rev {
                            "view.reveal_required"
                        } else {
                            "view.withheld"
                        };
                        assert!(raw >= 2);
                        assert_eq!((refusal.status, refusal.code.as_str()), (403, code));
                    }
                }
                match open_view(&host, actor, None) {
                    Err(e) if !ok => {
                        assert_eq!((e.status, e.code.as_str()), (403, "view.withheld"));
                    }
                    Err(e) => assert!(raw == 3 && e.code == "view.refused", "{e:?}"),
                    Ok(answer) => {
                        assert!(ok, "{actor} opened a withheld view");
                        openings = openings.saturating_add(1);
                        if raw != 3 {
                            let full = ppl
                                .into_iter()
                                .filter(|p| raw != 2 || p.2 >= 100_000)
                                .map(|p| row(p, true, raw == 1));
                            assert_eq!(answer.rows, full.collect::<Vec<_>>(), "{actor}");
                        }
                    }
                }
            }
            let after = host.verified_head().map_err(super::refused)?.commits;
            assert_eq!(after.saturating_sub(before), openings);
            Ok(())
        };
        let outcome = check();
        assert!(outcome.is_ok(), "view clearance: {outcome:?}");
    }
}
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "v2 confidential outcome fixtures and assertions"
)]
mod confidential_outcome {
    use std::collections::{BTreeMap, BTreeSet};

    use super::super::cell_fixture::{dev_host, put_row, writes};
    use super::super::query_support::governed::GovernedCommit as _;
    use super::demo_scope;
    use norn_api::actions::confidential::{opaque_receipt, should_redact_outcome};
    use norn_api::actions::{ActionCallOutcome as O, ActionCommit, ActionReceipt};
    use norn_api::{
        authz::{AccessRequest, Authorizer, ReadRequest, read_denied},
        host::DevHost,
        object_routes::get_queried_object,
        policy::{LocalActor, PolicyEngine, PolicyObjectAccess, with_actor},
        refusal::Refusal,
        scope::ScopeQuery,
    };
    use norn_cell::{
        HostStore, Model, SqliteCell, StoreOptions, engine::NativeEngine, flow_run::RunStarter,
    };
    use norn_ir::{ActionRoot, ArtifactEnvelope, RuntimeObject, RuntimeValue};
    use norn_kernel::action_commit::v2_exec::V2Policy;
    use norn_kernel::{
        ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
        ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, DecisionTurn, FactEvent,
        LogicalTime, Refusable, TypeCatalog, World, commit_action,
    };
    use serde_json::{Value, json};

    type ActionCell = SqliteCell<FactEvent, RuntimeObject, RuntimeObject, NativeEngine>;

    struct TreasuryFixture {
        host: DevHost<NativeEngine>,
        cell: ActionCell,
        action: ActionRoot,
        policy: V2Policy,
        action_artifact_id: String,
        action_version: String,
        judges_balance: bool,
    }

    fn deny_zero_vault(
        ty: &str,
        vals: Option<&BTreeMap<String, RuntimeValue>>,
    ) -> Result<(), ActionDenial> {
        let bal = vals
            .and_then(|v| v.get("balance"))
            .and_then(RuntimeValue::as_i64);
        if ty == "treasury.Vault" && bal == Some(0) {
            Err(ActionDenial::Forbidden {
                reason: "zero_post_state".into(),
            })
        } else {
            Ok(())
        }
    }

    struct TreasuryAuthz;
    impl Authorizer for TreasuryAuthz {
        fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn read(&self, _: &ReadRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn action(&self, r: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            deny_zero_vault(r.target.object_type.as_str(), r.target_values)
        }
        fn action_read(&self, r: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
            deny_zero_vault(r.target.object_type.as_str(), r.target_values)
        }
        fn action_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
            Ok(())
        }
        fn reveal(&self, a: &str, m: &str) -> bool {
            a == "auditor" && m == "treasury.balance"
        }
    }

    struct TreasuryPolicyAuthz<'a> {
        policy: &'a V2Policy,
        actor_release: bool,
        judges_balance: bool,
    }
    impl ActionAuthorizer for TreasuryPolicyAuthz<'_> {
        fn judged_fields(
            &self,
            _: Option<&ActionRoot>,
            _: &norn_ir::ObjectTypeName,
        ) -> Option<BTreeSet<String>> {
            Some(
                self.judges_balance
                    .then(|| "balance".to_owned())
                    .into_iter()
                    .collect(),
            )
        }
        fn v2_policy(&self) -> Option<&V2Policy> {
            Some(self.policy)
        }
        fn authorize(&self, r: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            if self.judges_balance {
                Authorizer::action(&TreasuryAuthz, r)
            } else {
                Ok(())
            }
        }
        fn authorize_read(&self, r: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
            if self.judges_balance {
                Authorizer::action_read(&TreasuryAuthz, r)
            } else {
                Ok(())
            }
        }
        fn authorize_read_type(
            &self,
            r: &ActionReadTypeAuthzRequest<'_>,
        ) -> Result<(), ActionDenial> {
            Authorizer::action_read_type(&TreasuryAuthz, r)
        }
        fn reveals_marking(&self, actor: &str, marking_id: &str) -> bool {
            Authorizer::reveal(&TreasuryAuthz, actor, marking_id)
        }
        fn opens_outcome(&self) -> bool {
            true
        }
        fn declassifies_marking(&self, actor: &str, marking_id: &str) -> bool {
            self.actor_release && actor == "cashier" && marking_id == "treasury.blind_count"
        }
    }

    struct ServedCountAuthz;
    impl Authorizer for ServedCountAuthz {
        fn judged_fields(&self, _: Option<&ActionRoot>, _: &str) -> Option<BTreeSet<String>> {
            Some(BTreeSet::from(["balance".to_owned()]))
        }
        fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
            let principal = request.access.principal();
            let resource = request.access.resource();
            let authorized_role = principal
                .roles
                .iter()
                .any(|role| matches!(role.as_str(), "cashier" | "supervisor"));
            if authorized_role && resource.object_type.starts_with("treasury.") {
                Ok(())
            } else {
                Err(read_denied())
            }
        }
        fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            Authorizer::action(&TreasuryAuthz, request)
        }
        fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
            Authorizer::action_read(&TreasuryAuthz, request)
        }
        fn action_read_type(
            &self,
            request: &ActionReadTypeAuthzRequest<'_>,
        ) -> Result<(), ActionDenial> {
            Authorizer::action_read_type(&TreasuryAuthz, request)
        }
        fn verified_principal(&self, actor: &str) -> Option<RunStarter> {
            Some(RunStarter {
                accountable_person: Some(actor.to_owned()),
                subject: actor.to_owned(),
                actor_kind: "user".into(),
                roles: vec![
                    match actor {
                        "supervisor" => "supervisor",
                        "cashier" => "cashier",
                        _ => "outsider",
                    }
                    .into(),
                ],
                role_table: String::new(),
            })
        }
        fn reveal(&self, actor: &str, marking: &str) -> bool {
            actor == "supervisor" && marking == "treasury.blind_count"
        }
        fn declassify(&self, actor: &str, marking: &str) -> bool {
            actor == "cashier" && marking == "treasury.blind_count"
        }
    }

    fn fixture_with(bal: i64, implicit: bool) -> TreasuryFixture {
        let mut docs: Vec<Value> =
            serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))
                .expect("t");
        if implicit {
            let e = docs[3]
                .pointer_mut("/payload/extensions/norn.v2~11.0.0")
                .expect("e");
            (
                e["action"]["preconditions"],
                e["action"]["refusals"],
                e["refusals"],
            ) = (json!([]), json!([]), json!([]));
        }
        let ledger = put_row("treasury.Ledger", "l1", [("note", "ops".into())]);
        let vault = put_row(
            "treasury.Vault",
            "v1",
            [("label", "main".into()), ("balance", bal.into())],
        );
        fixture_from(&docs, &[ledger, vault])
    }

    fn memory() -> NativeEngine {
        NativeEngine::open_in_memory().unwrap()
    }

    fn fixture_from(docs: &[Value], rows: &[norn_cell::FactWriteRow]) -> TreasuryFixture {
        fixture_on(memory(), docs, rows)
    }

    fn fixture_on(
        engine: NativeEngine,
        docs: &[Value],
        rows: &[norn_cell::FactWriteRow],
    ) -> TreasuryFixture {
        let arts: Vec<ArtifactEnvelope> = serde_json::from_value(docs.to_vec().into()).expect("a");
        let policy = V2Policy::from_artifacts(&arts).expect("policy");
        let action_env = &arts[3];
        let action: ActionRoot = action_env.payload.to_json_value().decode().expect("action");
        let make_store = |engine: NativeEngine| {
            let mut s: HostStore<NativeEngine> =
                super::super::action_cell::admitted_store_on(engine, docs, |m| {
                    norn_api::kernel_set::prepare_action_model_for(m, &arts)
                });
            s.commit(&writes("org_demo/dev".into(), 2, rows.to_vec()))
                .expect("seed");
            s
        };
        let host = dev_host(make_store(memory()), demo_scope(), TreasuryAuthz).expect("host");
        let cell =
            SqliteCell::new(make_store(engine), "org_demo/dev", |_| BTreeMap::new()).expect("c");
        TreasuryFixture {
            host,
            cell,
            action,
            policy,
            action_artifact_id: action_env.artifact_id.clone(),
            action_version: action_env.version.clone(),
            judges_balance: true,
        }
    }

    fn disburse_input(amount: i64) -> BTreeMap<String, RuntimeValue> {
        let RuntimeValue::Object(map) = serde_json::from_value(
            json!({"ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": amount}}),
        )
        .expect("i") else {
            panic!("expected object");
        };
        map
    }

    fn commit_vault(
        f: &mut TreasuryFixture,
        actor: &str,
        key: &str,
        input: BTreeMap<String, RuntimeValue>,
        now: LogicalTime,
    ) -> Result<ActionOutcome, Box<ActionRefusal<norn_cell::CellError>>> {
        let scope = BTreeMap::from([
            ("orgId".into(), "org_demo".into()),
            ("environmentId".into(), "dev".into()),
        ]);
        let call = ActionCall {
            action: &f.action,
            action_artifact_id: &f.action_artifact_id,
            action_version: &f.action_version,
            scope,
            actor: actor.into(),
            approved_intent: None,
            input,
            idempotency_key: key.into(),
            object_type: None,
            turn: DecisionTurn {
                id: format!("turn-{key}"),
                now,
                world: World::Main,
                consumes: None,
            },
            trace: None,
            seen: norn_kernel::SeenRecords::NotGiven,
        };
        f.cell.advance_to(now);
        let model = f.cell.owner().model().clone();
        let catalog = model.action_catalog();
        let authz = TreasuryPolicyAuthz {
            policy: &f.policy,
            actor_release: false,
            judges_balance: f.judges_balance,
        };
        commit_action(&mut f.cell, &catalog, &call, &authz).map_err(Box::new)
    }

    fn disburse(
        f: &mut TreasuryFixture,
        actor: &str,
        key: &str,
        amount: i64,
    ) -> Result<ActionReceipt, (u16, String)> {
        let now = LogicalTime::from_millis(10_000);
        let outcome = commit_vault(f, actor, key, disburse_input(amount), now).map_err(|err| {
            #[expect(
                clippy::wildcard_enum_match_arm,
                reason = "test harness only distinguishes 422/409/403 from unexpected 500 refusals"
            )]
            match *err {
                ActionRefusal::V2Domain { refusal, .. } => (422, refusal.code),
                ActionRefusal::IdempotencyConflict { .. } => {
                    (409, "action.idempotency_conflict".into())
                }
                ActionRefusal::PermissionDenied { .. } => (403, "authz.denied".into()),
                other => (500, format!("{other:?}")),
            }
        })?;
        if should_redact_outcome(&f.host, &f.policy, &f.action, actor) {
            return Ok(opaque_receipt("treasury.disburse", key, &outcome, &[7; 32]));
        }
        let (kind, rec, ver, seq) = match outcome {
            ActionOutcome::Committed {
                record,
                target_version,
                receipt,
            } => (O::Committed, record, target_version.0, receipt.seq.0),
            ActionOutcome::Replayed { record } => (O::Replayed, record, 1, 1),
        };
        Ok(ActionReceipt {
            outcome: kind,
            action_id: "treasury.disburse".into(),
            idempotency_key: key.into(),
            object_type: rec.object.object_type.as_str().into(),
            object_id: rec.object.key,
            version: ver,
            receipt: ActionCommit {
                commit_seq: seq,
                receipt_hash: "ok".into(),
                definitions_version: 1,
                model_hash: String::new(),
            },
            output: RuntimeValue::Null,
        })
    }

    #[test]
    fn an_installed_rule_that_reads_other_records_is_refused_alike() {
        use super::super::outcome_choice::{COMPARED, comparing};
        for place in COMPARED {
            let changed: Vec<ArtifactEnvelope> =
                serde_json::from_value(comparing(place).unwrap().into()).unwrap();
            let mut f = fixture_with(500, false);
            f.policy = V2Policy::from_artifacts(&changed).unwrap();
            f.action = changed[3].payload.to_json_value().decode().unwrap();
            let before = f.cell.owner().read().head_commit_seq().unwrap();
            for actor in ["operator", "auditor"] {
                for amount in [3, 900] {
                    let key = format!("{actor}-{amount}");
                    let now = LogicalTime::from_millis(10_000);
                    let told = commit_vault(&mut f, actor, &key, disburse_input(amount), now);
                    let code = told.unwrap_err().refusal().code;
                    assert_eq!(code, "ifc.v2.flow", "{place} {key}");
                    let after = f.cell.owner().read().head_commit_seq().unwrap();
                    assert_eq!(after, before, "{place} {key}");
                }
            }
        }
    }

    fn jstr(v: &impl serde::Serialize) -> String {
        serde_json::to_string(v).unwrap()
    }

    struct CountFixture {
        cell: ActionCell,
        policy: V2Policy,
        actor_release: bool,
        begin: ActionRoot,
        reconcile: ActionRoot,
    }

    fn count_bundle(policy_release: bool) -> (String, Vec<ArtifactEnvelope>, Model, V2Policy) {
        let mut docs: Vec<Value> = serde_json::from_str(include_str!(
            "../../norn-checker/tests/fixtures/v2/treasury.json"
        ))
        .unwrap();
        if policy_release {
            let grant: Value = serde_json::from_str(include_str!(
                "../../../verification/assurance/treasury-release.json"
            ))
            .unwrap();
            docs.iter_mut()
                .find(|doc| {
                    doc.get("artifactId").and_then(Value::as_str)
                        == Some("treasury.cash_office.policy")
                })
                .and_then(|doc| doc.pointer_mut("/payload/rules"))
                .and_then(Value::as_array_mut)
                .unwrap()
                .push(grant);
        }
        let canonical = serde_json::to_string(&docs).unwrap();
        let arts: Vec<ArtifactEnvelope> = serde_json::from_value(Value::Array(docs)).unwrap();
        let policy = V2Policy::from_artifacts(&arts).unwrap();
        let declared = norn_api::kernel_set::kernel_model(&arts).unwrap();
        let model = norn_api::kernel_set::prepare_action_model_for(&declared, &arts).unwrap();
        (canonical, arts, model, policy)
    }

    fn count_store_on(
        engine: NativeEngine,
        policy_release: bool,
    ) -> (HostStore<NativeEngine>, Vec<ArtifactEnvelope>, V2Policy) {
        let (canonical, arts, model, policy) = count_bundle(policy_release);
        let install = crate::cell_fixture::retained(canonical, "treasury-v2", 1);
        let mut store =
            HostStore::provision_definitions(engine, model, &install, "org_demo/dev").unwrap();
        let mut batch = writes(
            "org_demo/dev".into(),
            2,
            vec![
                put_row(
                    "treasury.CashDrawer",
                    "drawer-1",
                    [
                        (
                            "expected_balance",
                            norn_ir::Decimal::parse("1000.00").unwrap().into(),
                        ),
                        ("currency", "USD".into()),
                    ],
                ),
                put_row(
                    "treasury.CashShift",
                    "shift-1",
                    [
                        ("opened_on", "2026-01-01".into()),
                        ("status", "open".into()),
                    ],
                ),
            ],
        );
        batch.links.push(norn_cell::LinkChange::Add {
            object_type: "treasury.CashShift".into(),
            link: "drawer".into(),
            source: "shift-1".into(),
            target: "drawer-1".into(),
            values: BTreeMap::new(),
            target_type: Some("treasury.CashDrawer".into()),
        });
        store.commit(&batch).unwrap();
        (store, arts, policy)
    }

    fn count_store(
        policy_release: bool,
    ) -> (HostStore<NativeEngine>, Vec<ArtifactEnvelope>, V2Policy) {
        count_store_on(NativeEngine::open_in_memory().unwrap(), policy_release)
    }

    fn count_fixture(policy_release: bool, actor_release: bool) -> CountFixture {
        let (store, arts, policy) = count_store(policy_release);
        let action = |id: &str| {
            arts.iter()
                .find(|a| a.artifact_id == format!("treasury.{id}.action"))
                .unwrap()
                .payload
                .to_json_value()
                .decode()
                .unwrap()
        };
        CountFixture {
            cell: SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).unwrap(),
            policy,
            actor_release,
            begin: action("begin_count"),
            reconcile: action("reconcile_count"),
        }
    }

    fn served_count_host() -> DevHost<NativeEngine> {
        let (store, _, _) = count_store(true);
        dev_host(store, demo_scope(), ServedCountAuthz).unwrap()
    }

    fn send_served_count_action(
        host: &DevHost<NativeEngine>,
        actor: &LocalActor,
        action: &str,
        body: &str,
    ) -> (http::StatusCode, Value) {
        with_actor(Some(actor), || {
            norn_api::actions::v2::serve(
                host,
                Some(&actor.user_id),
                &PolicyObjectAccess,
                ("POST", &format!("/v2/actions/{action}"), body),
                10_000,
            )
        })
        .unwrap()
    }

    fn count_action(f: &mut CountFixture, amount: Option<&str>) -> Result<ActionOutcome, String> {
        let model = f.cell.owner().model().clone();
        let catalog = model.action_catalog();
        count_with_catalog(f, amount, &catalog)
    }

    fn count_with_catalog(
        f: &mut CountFixture,
        amount: Option<&str>,
        catalog: &TypeCatalog<'_>,
    ) -> Result<ActionOutcome, String> {
        let (id, action, args) = if let Some(counted) = amount {
            (
                "reconcile_count",
                &f.reconcile,
                json!({
                    "ids": {"shift": "shift-1", "drawer": "drawer-1", "count": "count-1"},
                    "input": {"counted": counted}
                }),
            )
        } else {
            (
                "begin_count",
                &f.begin,
                json!({"ids": {"shift": "shift-1"}}),
            )
        };
        let call = ActionCall {
            action,
            action_artifact_id: &format!("treasury.{id}.action"),
            action_version: "2.0.0",
            scope: BTreeMap::from([
                ("orgId".into(), "org_demo".into()),
                ("environmentId".into(), "dev".into()),
            ]),
            actor: "cashier".into(),
            approved_intent: None,
            input: serde_json::from_value(args).map_err(|error| error.to_string())?,
            idempotency_key: id.into(),
            object_type: None,
            turn: DecisionTurn {
                id: format!("turn-{id}"),
                now: LogicalTime::from_millis(10_000),
                world: World::Main,
                consumes: None,
            },
            trace: None,
            seen: norn_kernel::SeenRecords::NotGiven,
        };
        f.cell.advance_to(call.turn.now);
        commit_action(
            &mut f.cell,
            catalog,
            &call,
            &TreasuryPolicyAuthz {
                policy: &f.policy,
                actor_release: f.actor_release,
                judges_balance: true,
            },
        )
        .map_err(|e| e.refusal().code)
    }

    fn count_stage(f: &CountFixture, stage: &str) {
        let read = f.cell.owner().read();
        let shift = read
            .object("main", "treasury.CashShift", "shift-1")
            .unwrap()
            .unwrap();
        assert_eq!(shift.values["status"].as_str(), Some(stage));
        let drawer = read
            .object("main", "treasury.CashDrawer", "drawer-1")
            .unwrap()
            .unwrap();
        assert_amount(&drawer.values["expected_balance"], "1000");
        let count = read
            .object("main", "treasury.CashCount", "count-1")
            .unwrap();
        assert_eq!(count.is_some(), stage == "closed");
        let shifts = read
            .link_targets("main", "treasury.CashCount", "shift", "count-1", 2, 1024)
            .unwrap()
            .unwrap();
        if stage == "closed" {
            assert_eq!(shifts, ["shift-1"]);
            let markings = read
                .effective_markings("main", "treasury.CashCount", "count-1", None)
                .unwrap()
                .unwrap();
            assert_eq!(
                markings.get("variance").cloned().unwrap_or_default(),
                vec!["treasury.blind_count".to_owned()]
            );
            assert!(markings.get("counted").is_some_and(Vec::is_empty));
            assert!(markings.get("band").is_some_and(Vec::is_empty));
        } else {
            assert_eq!(shifts.len(), 0);
        }
    }

    fn assert_amount(actual: &RuntimeValue, expected: &str) {
        let amount = actual
            .as_decimal()
            .copied()
            .unwrap_or_else(|| norn_ir::Decimal::parse(actual.as_str().unwrap()).unwrap());
        assert_eq!(amount, norn_ir::Decimal::parse(expected).unwrap());
    }

    fn counting(policy: bool, actor: bool) -> CountFixture {
        let mut f = count_fixture(policy, actor);
        let started = count_action(&mut f, None);
        assert!(
            matches!(started, Ok(ActionOutcome::Committed { .. })),
            "{started:?}"
        );
        count_stage(&f, "counting");
        f
    }

    #[test]
    fn treasury_release_requires_both_policy_and_actor_and_leaves_no_refused_writes() {
        for (policy, actor, code) in [
            (false, false, "ifc.v2.flow"),
            (false, true, "ifc.v2.flow"),
            (true, false, "ifc.v2.uncleared"),
        ] {
            let mut f = counting(policy, actor);
            let refused = count_action(&mut f, Some("1000.01")).unwrap_err();
            assert_eq!(refused, code);
            count_stage(&f, "counting");
        }
        let mut f = count_fixture(true, true);
        let refused = count_action(&mut f, Some("1000.00")).unwrap_err();
        assert_eq!(refused, "treasury.shift_not_counting");
        count_stage(&f, "open");
    }

    #[test]
    fn treasury_count_link_requires_lineage_bound_to_the_installed_settings() {
        let mut f = counting(true, true);
        let model = f.cell.owner().model().clone();
        assert_ne!(model.setting_artifacts().len(), 0);
        let no_settings = norn_kernel::GoverningArtifacts::default();
        let stripped = model.action_catalog().with_settings(&no_settings);
        let refused = count_with_catalog(&mut f, Some("950.00"), &stripped).unwrap_err();
        assert_eq!(refused, "commit.classified_link_mutation");
        count_stage(&f, "counting");
        let retried = count_action(&mut f, Some("950.00"));
        assert!(
            matches!(retried, Ok(ActionOutcome::Committed { .. })),
            "{retried:?}"
        );
        count_stage(&f, "closed");
        let replay = count_action(&mut f, Some("950.00"));
        assert!(
            matches!(replay, Ok(ActionOutcome::Replayed { .. })),
            "{replay:?}"
        );
        count_stage(&f, "closed");
    }

    #[hegel::test(crate::hegel_cases(12))]
    fn an_action_over_marked_data_is_refused_or_leaves_its_link_unmarked(tc: hegel::TestCase) {
        let bound = tc.draw(hegel::generators::booleans());
        let cents = tc.draw(crate::ints::<u64>(95_000, 105_000));
        let counted = format!("{}.{:02}", cents / 100, cents % 100);
        let mut f = counting(true, true);
        let model = f.cell.owner().model().clone();
        let no_settings = norn_kernel::GoverningArtifacts::default();
        let catalog = if bound {
            model.action_catalog()
        } else {
            model.action_catalog().with_settings(&no_settings)
        };
        let done = count_with_catalog(&mut f, Some(&counted), &catalog);
        if bound {
            assert!(
                matches!(done, Ok(ActionOutcome::Committed { .. })),
                "{done:?}"
            );
        } else {
            assert_eq!(done.unwrap_err(), "commit.classified_link_mutation");
        }
        count_stage(&f, if bound { "closed" } else { "counting" });
        let read = f.cell.owner().read();
        for (kind, link) in [("CashCount", "shift"), ("CashShift", "drawer")] {
            let kind = format!("treasury.{kind}");
            assert!(!read.stores_link_markings("main", &kind, link).unwrap());
        }
        if bound {
            let receipt = read
                .receipt_for_fact_version("main", "treasury.CashCount", "count-1", 1)
                .unwrap();
            assert!(receipt.body.linked.iter().any(|row| row.link == "shift"));
        }
    }

    #[test]
    fn treasury_commits_only_exact_and_minor_variance_at_both_thresholds() {
        for (observed, variance, band) in [
            ("949.99", "-50.01", "major"),
            ("950.00", "-50.00", "minor"),
            ("999.99", "-0.01", "minor"),
            ("1000.00", "0.00", "exact"),
            ("1000.01", "0.01", "minor"),
            ("1050.00", "50.00", "minor"),
            ("1050.01", "50.01", "major"),
        ] {
            let mut f = counting(true, true);
            let result = count_action(&mut f, Some(observed));
            if band == "major" {
                let refused = result.unwrap_err();
                assert_eq!(refused, "treasury.variance_out_of_band");
                count_stage(&f, "counting");
                continue;
            }
            let ActionOutcome::Committed { receipt, .. } = result.unwrap() else {
                panic!("expected committed count at {observed}");
            };
            assert!(receipt.seq.0 > 0);
            count_stage(&f, "closed");
            let count = f
                .cell
                .owner()
                .read()
                .object("main", "treasury.CashCount", "count-1")
                .unwrap()
                .unwrap();
            assert_amount(&count.values["counted"], observed);
            assert_amount(&count.values["variance"], variance);
            assert_eq!(count.values["band"].as_str(), Some(band));
        }
    }

    fn commit_served_count(host: &DevHost<NativeEngine>, actor: &LocalActor) {
        for (action, body) in [
            (
                "treasury.begin_count",
                json!({"ids":{"shift":"shift-1"},"idempotencyKey":"served-begin"}),
            ),
            (
                "treasury.reconcile_count",
                json!({"ids":{"shift":"shift-1","drawer":"drawer-1","count":"count-1"},"input":{"counted":"950.00"},"idempotencyKey":"served-reconcile"}),
            ),
        ] {
            let body = body.to_string();
            let (status, response) = send_served_count_action(host, actor, action, &body);
            assert!(status.is_success(), "{status}: {response}");
            assert_eq!(response["ok"], true);
            assert!(
                response["receiptHash"]
                    .as_str()
                    .is_some_and(|handle| !handle.is_empty())
            );
            let output = response["output"].as_object().unwrap();
            assert!(
                output
                    .keys()
                    .all(|key| matches!(key.as_str(), "shift" | "count"))
            );
            assert!(
                output
                    .values()
                    .all(|row| row.as_object().is_some_and(|values| values
                        .keys()
                        .all(|name| matches!(name.as_str(), "counted" | "band" | "status"))))
            );
            assert!(!response.to_string().contains("1000.00"));
            assert!(!response.to_string().contains("-50.00"));
            let replay = send_served_count_action(host, actor, action, &body);
            assert_eq!(replay, (status, response));
        }
    }

    fn count_message(action: &str, key: &str) -> String {
        let body = if action == "treasury.begin_count" {
            json!({"ids": {"shift": "shift-1"}, "idempotencyKey": key})
        } else {
            json!({"ids": {"shift": "shift-1", "drawer": "drawer-1", "count": format!("count-{key}")},
                "input": {"counted": "950.00"}, "idempotencyKey": key})
        };
        body.to_string()
    }

    fn local_preview(
        host: &DevHost<NativeEngine>,
        action: &str,
        body: &str,
    ) -> (String, norn_cell_wasm::Preflight) {
        let actor = LocalActor::new("cashier", vec!["cashier".into()]);
        let ask = |verb: &str| {
            let path = format!("{action}/{verb}");
            let (status, answer) = send_served_count_action(host, &actor, &path, body);
            assert_eq!(status, 200, "{path}: {answer}");
            answer
        };
        let path = format!("/v2/actions/{action}/snapshot");
        let (status, snapshot) = with_actor(Some(&actor), || {
            norn_api::actions::v2::serve_http_json(
                host,
                Some(&actor.user_id),
                &PolicyObjectAccess,
                ("POST", &path, body),
                10_000,
            )
        })
        .unwrap();
        assert_eq!(status, 200, "{snapshot}");
        assert!(!snapshot.contains("unpredictable"), "{snapshot}");
        let token = serde_json::from_value(ask("capability")).unwrap();
        let mut asked: Value = serde_json::from_str(body).unwrap();
        asked["actionId"] = json!(action);
        let message = serde_json::from_value(asked).unwrap();
        let definitions = ask("definitions").to_string();
        let preflight = norn_cell_wasm::LocalCell::load(&definitions, &snapshot)
            .unwrap()
            .preflight(&message, Some(&token), 10_000);
        (snapshot, preflight)
    }

    #[test]
    fn the_local_preview_agrees_with_what_the_server_saved() {
        let actor = LocalActor::new("cashier", vec!["cashier".into()]);
        let host = served_count_host();
        let begin = "treasury.begin_count";
        let saves = [
            (begin, "treasury.shift_not_open"),
            ("treasury.reconcile_count", "ifc.uncleared"),
        ];
        norn_testkit::finite::check_property(saves, |(action, next)| {
            let asked = count_message(action, "one");
            let preview = local_preview(&host, action, &asked).1.optimistic_preview;
            assert_eq!(preview.is_some(), action == begin);
            let (status, saved) = send_served_count_action(&host, &actor, action, &asked);
            assert_eq!(status, 200, "{saved}");
            if let Some(preview) = preview {
                assert_eq!(json!(preview.output), saved["output"]);
            }
            for (key, expected) in [("one", "commit.v2.replayed"), ("two", next)] {
                let told = local_preview(&host, action, &count_message(action, key)).1;
                let code = told.refusal.map(|refusal| refusal.code);
                assert_eq!(code.as_deref(), Some(expected), "{action} {key}");
            }
        });
    }

    #[test]
    fn a_deleted_call_looks_like_no_call_in_a_snapshot() {
        let action = "treasury.begin_count";
        let body = count_message(action, "one");
        let (object_type, key) = (
            norn_kernel::ACTION_CALL_TYPE.to_owned(),
            format!("{action}/one"),
        );
        let snapshot = |call: Option<(&str, bool)>| {
            let (mut store, _, _) = count_store(true);
            if let Some((caller, deleted)) = call {
                let call: norn_kernel::ActionCallRecord = serde_json::from_value(json!({
                    "actionId": action, "actor": caller, "turn": "one", "transition": action,
                    "object": {"objectType": "treasury.CashShift", "key": "shift-1"},
                    "input": {}, "from": "open", "to": "counting"
                }))
                .unwrap();
                let saved = norn_cell::FactWriteRow::Put {
                    object_type: object_type.clone(),
                    key: key.clone(),
                    values: call.to_values(),
                };
                let gone = norn_cell::FactWriteRow::Delete {
                    object_type: object_type.clone(),
                    key: key.clone(),
                };
                let rows = [(3, saved), (4, gone)];
                for (at, row) in rows.into_iter().take(1 + usize::from(deleted)) {
                    store
                        .commit(&writes("org_demo/dev".into(), at, vec![row]))
                        .unwrap();
                }
            }
            let host = dev_host(store, demo_scope(), ServedCountAuthz).unwrap();
            local_preview(&host, action, &body)
        };
        let absent = snapshot(None);
        assert!(absent.1.can_run, "{:?}", absent.1.refusal);
        norn_testkit::finite::check_property(["cashier", "supervisor"], |caller| {
            assert_eq!(snapshot(Some((caller, true))), absent, "{caller}");
        });
        let kept = snapshot(Some(("cashier", false)));
        assert_ne!(kept.0, absent.0);
        assert!(!kept.1.can_run);
        assert_eq!(snapshot(Some(("supervisor", false))), absent);
    }

    #[test]
    fn a_call_someone_else_made_looks_like_no_call_in_a_snapshot() {
        let action = "treasury.begin_count";
        let asked = count_message(action, "one");
        let seen = |caller: &str, key: &str| {
            let host = served_count_host();
            let caller = LocalActor::new(caller, vec![caller.into()]);
            let body = count_message(action, key);
            let (status, saved) = send_served_count_action(&host, &caller, action, &body);
            assert_eq!(status, 200, "{saved}");
            local_preview(&host, action, &asked)
        };
        norn_testkit::finite::check_property(["cashier", "supervisor"], |caller| {
            let (used, unused) = (seen(caller, "one"), seen(caller, "two"));
            assert_eq!(used == unused, caller != "cashier", "{caller}");
        });
    }

    #[test]
    fn served_treasury_count_hides_marked_values_until_a_governed_read() {
        let host = served_count_host();
        let actor = LocalActor::new("cashier", vec!["cashier".into()]);
        commit_served_count(&host, &actor);

        let query = ScopeQuery {
            org_id: Some("org_demo".into()),
            environment_id: Some("dev".into()),
        };
        let hidden = with_actor(Some(&actor), || {
            get_queried_object(
                &host.reads(),
                &query,
                Some("cashier"),
                "treasury.CashCount",
                "count-1",
                &PolicyObjectAccess,
            )
        })
        .unwrap();
        let hidden_values = hidden.values.as_ref().unwrap();
        assert_amount(&hidden_values["counted"], "950.00");
        assert_eq!(hidden_values["band"].as_str(), Some("minor"));
        assert_eq!(hidden_values["variance"].as_str(), Some("•••"));
        assert!(hidden.masked.contains_key("variance"));

        let supervisor = LocalActor::new("supervisor", vec!["supervisor".into()]);
        let visible = with_actor(Some(&supervisor), || {
            get_queried_object(
                &host.reads(),
                &query,
                Some("supervisor"),
                "treasury.CashCount",
                "count-1",
                &PolicyObjectAccess,
            )
        })
        .unwrap();
        let visible_values = visible.values.as_ref().unwrap();
        assert_amount(&visible_values["counted"], "950.00");
        assert_eq!(visible_values["variance"].as_str(), Some("•••"));
        assert_eq!(visible_values["band"].as_str(), Some("minor"));
        assert!(
            visible
                .masked
                .get("variance")
                .is_some_and(|mask| mask.revealable)
        );

        let revealed = with_actor(Some(&supervisor), || {
            norn_api::privacy::reveal(
                &host,
                &query,
                Some("supervisor"),
                ("treasury.CashCount", "count-1"),
                &norn_api::privacy::NornRevealRequest {
                    property: "variance".into(),
                    purpose: Some("review completed cash count".into()),
                    idempotency_key: "supervisor-variance".into(),
                    expected_version: Some(
                        visible
                            .version
                            .and_then(std::num::NonZeroU64::new)
                            .expect("current count version"),
                    ),
                },
                &PolicyObjectAccess,
            )
        })
        .unwrap();
        assert_amount(&revealed.value, "-50.00");
        assert_eq!(revealed.receipt.actor, "supervisor");
        assert_eq!(revealed.receipt.property, "variance");
        assert_eq!(revealed.receipt.markings, ["treasury.blind_count"]);
        assert!(revealed.receipt.commit_seq > 0);

        let outsider = LocalActor::new("outsider", vec!["outsider".into()]);
        let refused = with_actor(Some(&outsider), || {
            get_queried_object(
                &host.reads(),
                &query,
                Some("outsider"),
                "treasury.CashCount",
                "count-1",
                &PolicyObjectAccess,
            )
        });
        assert_eq!(refused.err().unwrap().code, read_denied().code);
    }

    #[test]
    fn policy_engine_tracks_installed_receipt_refresh_and_cell_isolation() {
        use http::StatusCode;
        let policy_host = |store| {
            let policy = PolicyEngine::new();
            policy.refresh(&store).unwrap();
            (
                dev_host(store, demo_scope(), policy.clone()).unwrap(),
                policy,
            )
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy_engine.sqlite");
        let (store, _, _) = count_store_on(
            NativeEngine::open(&path, StoreOptions::default()).unwrap(),
            false,
        );
        let (host, policy) = policy_host(store);
        assert_eq!(
            policy.authority_identity(),
            Some((1, "treasury-v2".to_owned()))
        );
        let cashier = LocalActor::new("cashier", vec!["cashier".to_owned()]);
        let post =
            |h: &DevHost<NativeEngine>, act, req| send_served_count_action(h, &cashier, act, req);
        let begin = json!({"ids":{"shift":"shift-1"},"idempotencyKey":"pe-begin"}).to_string();
        let reconcile = json!({
            "ids":{"shift":"shift-1","drawer":"drawer-1","count":"count-1"},
            "input":{"counted":"950.00"},
            "idempotencyKey":"pe-reconcile"
        })
        .to_string();
        let (status, body) = post(&host, "treasury.begin_count", &begin);
        assert_eq!((status, &body["ok"]), (StatusCode::OK, &json!(true)));

        let (updated_json, _, updated_model, _) = count_bundle(true);
        let installed = host
            .install_definitions(
                updated_model.clone(),
                crate::cell_fixture::retained(updated_json, "treasury-v2-release", 10_000),
                Some(1),
            )
            .unwrap();
        assert_eq!(installed.version, 2);
        let (stale_status, stale_body) = post(&host, "treasury.reconcile_count", &reconcile);
        assert_eq!(
            stale_status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{stale_body}"
        );
        assert_eq!(
            stale_body["refusal"]["code"],
            norn_api::refusal::codes::HOST_ERROR
        );

        let reopened = HostStore::open(&path, updated_model, StoreOptions::default()).unwrap();
        policy.refresh(&reopened).unwrap();
        drop(reopened);
        assert_eq!(
            policy.authority_identity(),
            Some((2, "treasury-v2-release".to_owned()))
        );
        let (ok_status, ok_body) = post(&host, "treasury.reconcile_count", &reconcile);
        assert_eq!((ok_status, &ok_body["ok"]), (StatusCode::OK, &json!(true)));

        let (peer_host, peer_policy) = policy_host(count_store(true).0);
        let (blocked_host, blocked_policy) = policy_host(count_store(false).0);
        assert_eq!(
            peer_policy.authority_identity(),
            blocked_policy.authority_identity()
        );
        with_actor(Some(&cashier), || {
            assert!(peer_policy.declassify("cashier", "treasury.blind_count"));
            assert!(!blocked_policy.declassify("cashier", "treasury.blind_count"));
        });
        commit_served_count(&peer_host, &cashier);
        assert_eq!(
            post(&blocked_host, "treasury.begin_count", &begin).0,
            StatusCode::OK
        );
        let (denied_status, denied_body) =
            post(&blocked_host, "treasury.reconcile_count", &reconcile);
        assert_eq!(denied_status, StatusCode::FORBIDDEN, "{denied_body}");
        assert_eq!(denied_body["refusal"]["code"], "ifc.v2.flow");
    }

    #[hegel::test(crate::hegel_cases(8))]
    fn uncleared_caller_sees_identical_opaque_outcome_while_cleared_principals_observe_exact_state(
        tc: hegel::TestCase,
    ) {
        let (imp, amt) = (
            tc.draw(hegel::generators::booleans()),
            tc.draw(crate::ints::<i64>(20, 350)),
        );
        let hi = amt
            .saturating_mul(2)
            .saturating_add(tc.draw(crate::ints::<i64>(20, 200)));
        let lo = tc.draw(crate::ints::<i64>(1, amt.saturating_sub(1)));
        check_opaque_and_cleared_outcomes(imp, amt, hi, lo);
    }

    #[test]
    fn checked_treasury_hides_both_explicit_and_implicit_refusals() {
        for implicit in [false, true] {
            check_opaque_and_cleared_outcomes(implicit, 20, 80, 19);
        }
    }

    fn check_opaque_and_cleared_outcomes(imp: bool, amt: i64, hi: i64, lo: i64) {
        let want = if imp {
            "core.out_of_range"
        } else {
            "treasury.insufficient_funds"
        };
        let (mut ch, mut rh) = (fixture_with(hi, imp), fixture_with(lo, imp));
        let (c1, r1) = (
            disburse(&mut ch, "operator", "k1", amt).unwrap(),
            disburse(&mut rh, "operator", "k1", amt).unwrap(),
        );
        assert_eq!(
            (c1.outcome, c1.version, c1.receipt.commit_seq),
            (O::Accepted, 0, 0)
        );
        let j1 = jstr(&c1);
        assert_eq!(j1, jstr(&r1));
        assert_eq!(jstr(&disburse(&mut ch, "operator", "k1", amt).unwrap()), j1);
        assert_eq!(jstr(&disburse(&mut rh, "operator", "k1", amt).unwrap()), j1);
        for fixture in [&mut ch, &mut rh] {
            let reader = fixture.cell.owner().read();
            let marks = |version| {
                reader
                    .effective_markings(
                        norn_cell::MAIN_WORLD,
                        norn_kernel::ACTION_CALL_TYPE,
                        "treasury.disburse/k1",
                        version,
                    )
                    .unwrap()
                    .unwrap()
            };
            let saved = marks(None);
            assert_eq!(saved, marks(Some(1)));
            assert_eq!(saved["input"], ["treasury.balance"]);
            assert_eq!(jstr(&disburse(fixture, "operator", "k1", amt).unwrap()), j1);
        }
        let alt = amt.saturating_add(1);
        assert_eq!(
            disburse(&mut ch, "operator", "k1", alt).unwrap_err(),
            disburse(&mut rh, "operator", "k1", alt).unwrap_err()
        );
        let ok = disburse(&mut ch, "auditor", "k2", amt).unwrap();
        assert!(ok.outcome == O::Committed && ok.version > 0 && ok.receipt.commit_seq > 0);
        assert_eq!(
            disburse(&mut rh, "auditor", "k2", amt).unwrap_err(),
            (422, want.into())
        );
        assert_eq!(
            disburse(&mut rh, "auditor", "k2", amt).unwrap_err(),
            (422, want.into())
        );
        let k2_op = disburse(&mut ch, "operator", "k2", amt).unwrap_err();
        assert_eq!(k2_op, (409, "action.idempotency_conflict".into()));
        assert_eq!(k2_op, disburse(&mut rh, "operator", "k2", amt).unwrap_err());
    }

    struct DisclosingCountAuthz(bool);
    impl Authorizer for DisclosingCountAuthz {
        fn judged_fields(&self, _: Option<&ActionRoot>, _: &str) -> Option<BTreeSet<String>> {
            Some(BTreeSet::from(["balance".to_owned()]))
        }
        fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
            ServedCountAuthz.authorize(request)
        }
        fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
            ServedCountAuthz.read(request)
        }
        fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            ServedCountAuthz.action(request)
        }
        fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
            ServedCountAuthz.action_read(request)
        }
        fn action_read_type(
            &self,
            request: &ActionReadTypeAuthzRequest<'_>,
        ) -> Result<(), ActionDenial> {
            ServedCountAuthz.action_read_type(request)
        }
        fn verified_principal(&self, actor: &str) -> Option<RunStarter> {
            ServedCountAuthz.verified_principal(actor)
        }
        fn reveal(&self, actor: &str, marking: &str) -> bool {
            ServedCountAuthz.reveal(actor, marking)
        }
        fn declassify(&self, actor: &str, marking: &str) -> bool {
            ServedCountAuthz.declassify(actor, marking)
        }
        fn disclose_refusal_detail(
            &self,
            _request: &norn_api::authz::RefusalDetailRequest<'_>,
        ) -> bool {
            self.0
        }
    }

    fn authored_count_store(category: &str, message: &str) -> HostStore<NativeEngine> {
        let mut docs: Vec<Value> = serde_json::from_str(include_str!(
            "../../norn-checker/tests/fixtures/v2/treasury.json"
        ))
        .unwrap();
        let grant: Value = serde_json::from_str(include_str!(
            "../../../verification/assurance/treasury-release.json"
        ))
        .unwrap();
        docs.iter_mut()
            .find(|doc| {
                doc.get("artifactId").and_then(Value::as_str) == Some("treasury.cash_office.policy")
            })
            .and_then(|doc| doc.pointer_mut("/payload/rules"))
            .and_then(Value::as_array_mut)
            .unwrap()
            .push(grant);
        for (idx, pointer) in [
            (4, "/payload/extensions/norn.v2~11.0.0/refusals/1"),
            (6, "/payload/extensions/norn.v2~11.0.0/refusals/2"),
        ] {
            let obj = docs
                .get_mut(idx)
                .and_then(|doc| doc.pointer_mut(pointer))
                .and_then(Value::as_object_mut)
                .unwrap();
            obj.insert("category".into(), json!(category));
            obj.insert("message".into(), json!(message));
        }
        let canonical = serde_json::to_string(&docs).unwrap();
        let arts: Vec<ArtifactEnvelope> = serde_json::from_value(Value::Array(docs)).unwrap();
        let declared = norn_api::kernel_set::kernel_model(&arts).unwrap();
        let model = norn_api::kernel_set::prepare_action_model_for(&declared, &arts).unwrap();
        let install = crate::cell_fixture::retained(canonical, "treasury-authored-copy", 1);
        let mut store = HostStore::provision_definitions(
            NativeEngine::open_in_memory().unwrap(),
            model,
            &install,
            "org_demo/dev",
        )
        .unwrap();
        let mut batch = writes(
            "org_demo/dev".into(),
            2,
            vec![
                put_row(
                    "treasury.CashDrawer",
                    "drawer-1",
                    [
                        (
                            "expected_balance",
                            norn_ir::Decimal::parse("1000.00").unwrap().into(),
                        ),
                        ("currency", "USD".into()),
                    ],
                ),
                put_row(
                    "treasury.CashShift",
                    "shift-1",
                    [
                        ("opened_on", "2026-01-01".into()),
                        ("status", "counting".into()),
                    ],
                ),
            ],
        );
        batch.links.push(norn_cell::LinkChange::Add {
            object_type: "treasury.CashShift".into(),
            link: "drawer".into(),
            source: "shift-1".into(),
            target: "drawer-1".into(),
            values: BTreeMap::new(),
            target_type: Some("treasury.CashDrawer".into()),
        });
        store.commit(&batch).unwrap();
        store
    }

    #[test]
    fn hosted_v2_native_surfaces_authored_refusal_copy_and_enforces_guards() {
        use http::StatusCode;
        let copy = "Variance exceeds the allowed threshold for this shift.";
        let cashier = LocalActor::new("cashier", vec!["cashier".to_owned()]);
        let req = json!({
            "ids": {"shift": "shift-1", "drawer": "drawer-1", "count": "count-1"},
            "input": {"counted": "900.00"},
            "idempotencyKey": "authored-refusal-1"
        })
        .to_string();

        let policy_store = authored_count_store("precondition", copy);
        let policy = PolicyEngine::new();
        policy.refresh(&policy_store).unwrap();
        let policy_host = dev_host(policy_store, demo_scope(), policy).unwrap();
        let (status, body) =
            send_served_count_action(&policy_host, &cashier, "treasury.reconcile_count", &req);
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["ok"], json!(false));
        assert_eq!(body["refusal"]["code"], "treasury.variance_out_of_band");
        assert_eq!(body["refusal"]["message"], copy);
        assert_eq!(body["refusal"]["explanation"], Refusal::UNPROVEN_DETAIL);
        assert_eq!(body["refusal"]["reason"], Value::Null);

        let (preflight_status, preflight_body) = send_served_count_action(
            &policy_host,
            &cashier,
            "treasury.reconcile_count/preflight",
            &req,
        );
        assert_eq!(
            preflight_status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{preflight_body}"
        );
        assert_eq!(preflight_body["refusal"]["message"], copy);
        assert_eq!(
            preflight_body["refusal"]["explanation"],
            Refusal::UNPROVEN_DETAIL
        );
        assert_eq!(preflight_body["refusal"]["reason"], Value::Null);

        let disclosed_host = dev_host(
            authored_count_store("precondition", copy),
            demo_scope(),
            DisclosingCountAuthz(true),
        )
        .unwrap();
        let (status, body) =
            send_served_count_action(&disclosed_host, &cashier, "treasury.reconcile_count", &req);
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["refusal"]["message"], copy);
        assert_eq!(body["refusal"]["explanation"], copy);
        assert_eq!(body["refusal"]["reason"]["values"]["band"], "major");

        let hidden_host = dev_host(
            authored_count_store("visibility", "Hidden refusal copy."),
            demo_scope(),
            DisclosingCountAuthz(true),
        )
        .unwrap();
        let (status, body) =
            send_served_count_action(&hidden_host, &cashier, "treasury.reconcile_count", &req);
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["refusal"]["message"], "not found");
        assert_eq!(body["refusal"]["explanation"], Refusal::UNPROVEN_DETAIL);
        assert_eq!(body["refusal"]["reason"], Value::Null);

        let malformed_host = dev_host(
            authored_count_store("precondition", "Interpolated {band}"),
            demo_scope(),
            DisclosingCountAuthz(true),
        )
        .unwrap();
        let (status, body) =
            send_served_count_action(&malformed_host, &cashier, "treasury.reconcile_count", &req);
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["refusal"]["code"], "action.v2_refused");
        assert_ne!(body["refusal"]["message"], "Interpolated {band}");
    }

    use norn_api::object_routes::activity::{ActivityParams, get_activity};

    const DAY_MS: u64 = 86_400_000;

    type Revision = (u64, &'static str, i64, i64);

    fn revise_documents(guarded: bool) -> Vec<Value> {
        let mut docs: Vec<Value> =
            serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json")).unwrap();
        let number = json!({"kind": "int", "lo": 0, "hi": 1000});
        *docs[2]
            .pointer_mut("/payload/objectType/properties/0/type")
            .unwrap() = json!({"kind": "integer"});
        *docs[2]
            .pointer_mut("/payload/extensions/norn.v2~11.0.0/object/properties/label/type")
            .unwrap() = number.clone();
        docs[3]["payload"]["inputSchema"]["properties"]["input"] = json!({
            "type": "object",
            "properties": {"balance": {"type": "integer"}, "label": {"type": "integer"}},
            "required": ["balance", "label"], "additionalProperties": false
        });
        let extension = docs[3]
            .pointer_mut("/payload/extensions/norn.v2~11.0.0")
            .unwrap();
        let slice = extension["action"]["slice"].clone();
        let rule = |id: &str, param: &str, output: Value, body: Value| {
            json!({
                "ruleId": id, "ruleVersion": "3", "params": {param: number}, "output": output,
                "slice": slice,
                "program": {"params": [{"name": param, "ty": number}], "body": body}
            })
        };
        let writes: Vec<Value> = ["balance", "label"]
            .iter()
            .map(|property| {
                json!({
                    "binding": "vault", "objectType": "treasury.Vault", "property": property,
                    "rule": rule(
                        &format!("treasury.disburse.write.vault.{property}"), property, number.clone(),
                        json!({"lets": [{"id": 0, "ty": number, "op": {"kind": "param", "param": 0}}], "result": 0})
                    )
                })
            })
            .collect();
        let guard = rule(
            "treasury.disburse.refuse.0",
            "label",
            json!({"kind": "bool"}),
            json!({"lets": [
                {"id": 0, "ty": number, "op": {"kind": "read", "path": {"alias": "vault", "property": "label"}}},
                {"id": 1, "ty": number, "op": {"kind": "param", "param": 0}},
                {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "gt", "lhs": 0, "rhs": 1}}
            ], "result": 2}),
        );
        let action = extension["action"].as_object_mut().unwrap();
        action.remove("confidentialOutcome");
        action["inputSchema"] = json!({"balance": number, "label": number});
        action["writes"] = json!(writes);
        if guarded {
            action["preconditions"][0]["rule"] = guard;
        } else {
            action["preconditions"] = json!([]);
            action["refusals"] = json!([]);
            extension["refusals"] = json!([]);
        }
        docs
    }

    fn revised(guarded: bool, revisions: &[Revision]) -> DevHost<NativeEngine> {
        dev_host(
            revised_store(guarded, revisions),
            demo_scope(),
            TreasuryAuthz,
        )
        .unwrap()
    }

    fn revised_store(guarded: bool, revisions: &[Revision]) -> HostStore<NativeEngine> {
        revised_store_on(memory(), &revise_documents(guarded), revisions)
    }

    fn revised_store_on(
        engine: NativeEngine,
        docs: &[Value],
        revisions: &[Revision],
    ) -> HostStore<NativeEngine> {
        let ((_, _, label, balance), later) = revisions.split_first().unwrap();
        let vault = |key: &str| {
            put_row(
                "treasury.Vault",
                key,
                [("label", (*label).into()), ("balance", (*balance).into())],
            )
        };
        let ledger = put_row("treasury.Ledger", "l1", [("note", "ops".into())]);
        let rows = [ledger, vault("till"), vault("other")];
        let mut f = fixture_on(engine, docs, &rows);
        f.judges_balance = false;
        for (index, (day, key, label, balance)) in (3_u64..).zip(later) {
            let RuntimeValue::Object(input) = serde_json::from_value(json!({
                "ids": {"ledger": "l1", "vault": key},
                "input": {"label": label, "balance": balance}
            }))
            .unwrap() else {
                panic!("expected object");
            };
            let now = LogicalTime::from_millis(day.saturating_mul(DAY_MS).saturating_add(index));
            let outcome = commit_vault(&mut f, "operator", &format!("r{index}"), input, now);
            assert!(
                matches!(outcome, Ok(ActionOutcome::Committed { .. })),
                "{outcome:?}"
            );
        }
        f.cell.into_store()
    }

    fn label_from_balance(marked: bool) -> Vec<Value> {
        let mut docs = revise_documents(false);
        for path in [
            "/payload/objectType/properties/1",
            "/payload/extensions/norn.v2~11.0.0/object/properties/balance",
        ] {
            let balance = docs[2].pointer_mut(path).unwrap();
            balance.as_object_mut().unwrap().remove("markings");
        }
        let read = json!({"kind": "read", "path": {"alias": "vault", "property": "balance"}});
        *docs[3]
            .pointer_mut(
                "/payload/extensions/norn.v2~11.0.0/action/writes/1/rule/program/body/lets/0/op",
            )
            .unwrap() = read;
        let mut balance = json!({"id": "balance", "type": {"kind": "integer"}});
        if marked {
            balance["markings"] = json!(["treasury.balance"]);
        }
        let mut held = docs[5].clone();
        held["artifactId"] = json!("treasury.Held.entity");
        held["namespace"] = json!("treasury");
        held["name"] = json!("Held");
        held["payload"]["interface"] = json!({"name": "treasury.Held", "properties": [balance]});
        docs.push(held);
        for path in [
            "/payload/objectType/implements",
            "/payload/extensions/norn.v2~11.0.0/object/implements",
        ] {
            let interfaces = docs[2].pointer_mut(path).unwrap();
            interfaces
                .as_array_mut()
                .unwrap()
                .push(json!("treasury.Held"));
        }
        docs
    }

    #[hegel::test(crate::hegel_cases(16))]
    fn an_accepted_call_replays_after_its_source_gains_a_marking(tc: hegel::TestCase) {
        let [held, sent] = std::array::from_fn(|_| tc.draw(crate::ints(1_i64, 1000)));
        let repeats = tc.draw(crate::ints(1_u64, 3));
        let ledger = put_row("treasury.Ledger", "l1", [("note", "ops".into())]);
        let vault = put_row(
            "treasury.Vault",
            "v1",
            [("label", 0_i64.into()), ("balance", held.into())],
        );
        let mut f = fixture_from(&label_from_balance(false), &[ledger, vault]);
        let input = || {
            let RuntimeValue::Object(input) = serde_json::from_value(json!({
                "ids": {"ledger": "l1", "vault": "v1"},
                "input": {"label": sent, "balance": sent}
            }))
            .unwrap() else {
                panic!("expected object");
            };
            input
        };
        let at = |tick: u64| LogicalTime::from_millis(DAY_MS.saturating_add(tick));
        let first = commit_vault(&mut f, "operator", "kept", input(), at(0));
        let Ok(ActionOutcome::Committed { record, .. }) = first else {
            panic!("{first:?}");
        };
        let marked: Vec<ArtifactEnvelope> =
            serde_json::from_value(label_from_balance(true).into()).unwrap();
        f.policy = V2Policy::from_artifacts(&marked).unwrap();
        for tick in 1..=repeats {
            let again = commit_vault(&mut f, "operator", "kept", input(), at(tick));
            let Ok(ActionOutcome::Replayed { record: kept }) = again else {
                panic!("{again:?}");
            };
            assert_eq!(kept, record);
        }
        let fresh = commit_vault(&mut f, "operator", "new", input(), at(9));
        assert!(fresh.is_err(), "{fresh:?}");
    }

    struct AuditedTreasury;
    impl Authorizer for AuditedTreasury {
        fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
            TreasuryAuthz.authorize(request)
        }
        fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
            TreasuryAuthz.read(request)
        }
        fn reveal(&self, actor: &str, marking: &str) -> bool {
            TreasuryAuthz.reveal(actor, marking)
        }
        fn audits(&self, actor: &str) -> bool {
            actor == "supervisor"
        }
    }

    fn activity(
        host: &DevHost<NativeEngine>,
        actor: &str,
        params: &ActivityParams,
    ) -> Result<Value, Refusal> {
        get_activity(
            &host.reads(),
            &super::super::cell_fixture::demo_query(),
            Some(actor),
            params,
            &super::super::hosted_read::Mapping,
        )
        .map(|page| serde_json::to_value(page).unwrap())
    }

    fn till() -> ActivityParams {
        ActivityParams {
            object_type: Some("treasury.Vault".into()),
            id: Some("till".into()),
            ..ActivityParams::default()
        }
    }

    fn history(host: &DevHost<NativeEngine>, actor: &str) -> Value {
        let doc = norn_api::object_routes::lineage::get_object_lineage(
            &host.reads(),
            &super::super::cell_fixture::demo_query(),
            Some(actor),
            "treasury.Vault",
            "till",
            &super::super::hosted_read::Mapping,
        )
        .unwrap();
        serde_json::to_value(doc).unwrap()
    }

    fn partial(days: &[String], truncated: bool) -> Value {
        let days: Vec<Value> = days
            .iter()
            .map(|day| {
                json!({"day": day, "changedProperties": ["label"], "withheldProperties": ["balance"]})
            })
            .collect();
        json!({"objectType": "treasury.Vault", "id": "till", "versions": [],
            "truncated": truncated, "partial": true, "days": days})
    }

    fn changed(full: &Value) -> Vec<Value> {
        let versions = full["versions"].as_array().unwrap();
        versions
            .iter()
            .map(|version| version["changedProperties"].clone())
            .collect()
    }

    #[test]
    fn a_withheld_property_leaves_no_trace_in_the_history() {
        let base: &[Revision] = &[
            (0, "till", 1, 70),
            (2, "till", 2, 70),
            (5, "till", 3, 71),
            (5, "till", 4, 71),
        ];
        let shown = partial(
            &["1970-01-06", "1970-01-03", "1970-01-01"].map(Into::into),
            false,
        );
        let host = revised(true, base);
        let full = history(&host, "auditor");
        assert_eq!(history(&host, "operator"), shown);
        assert_eq!(
            (&full["partial"], &full["days"]),
            (&Value::Null, &Value::Null)
        );
        let both = json!(["balance", "label"]);
        assert_eq!(
            changed(&full),
            [json!(["label"]), both.clone(), json!(["label"]), both]
        );
        let leaks: [(&str, &[Revision]); 6] = [
            (
                "value",
                &[
                    (0, "till", 1, 90),
                    (2, "till", 2, 90),
                    (5, "till", 3, 91),
                    (5, "till", 4, 91),
                ],
            ),
            (
                "whether it changed",
                &[
                    (0, "till", 1, 70),
                    (2, "till", 2, 70),
                    (5, "till", 3, 70),
                    (5, "till", 4, 70),
                ],
            ),
            (
                "change beside a visible one",
                &[
                    (0, "till", 1, 70),
                    (2, "till", 2, 71),
                    (5, "till", 3, 71),
                    (5, "till", 4, 71),
                ],
            ),
            (
                "count of entries",
                &[
                    (0, "till", 1, 70),
                    (2, "till", 2, 70),
                    (2, "till", 2, 71),
                    (2, "till", 2, 72),
                    (5, "till", 4, 72),
                ],
            ),
            (
                "time of an entry",
                &[
                    (0, "till", 1, 70),
                    (2, "till", 2, 70),
                    (3, "till", 2, 71),
                    (5, "till", 4, 71),
                    (9, "till", 4, 72),
                ],
            ),
            (
                "commit and receipt",
                &[
                    (0, "till", 1, 70),
                    (1, "other", 5, 80),
                    (2, "till", 2, 70),
                    (5, "till", 3, 71),
                    (5, "till", 4, 71),
                ],
            ),
        ];
        for guarded in [true, false] {
            let host = revised(guarded, base);
            assert_eq!(history(&host, "operator"), shown, "{guarded}");
            let full = history(&host, "auditor");
            for (leak, revisions) in leaks {
                let host = revised(guarded, revisions);
                assert_eq!(history(&host, "operator"), shown, "{leak} {guarded}");
                let same = history(&host, "auditor") == full;
                assert_eq!(same, leak == "value", "{leak} {guarded}");
            }
        }
    }

    const TILL: &[Revision] = &[
        (0, "till", 1, 70),
        (2, "till", 2, 70),
        (5, "till", 3, 71),
        (5, "till", 4, 71),
    ];

    #[test]
    fn activity_names_the_person_action_and_values_only_to_a_full_reader() {
        let host = revised(true, TILL);
        let full = activity(&host, "auditor", &till()).unwrap();
        let entries = full["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0]["day"], "1970-01-06");
        assert_eq!(entries[0]["partial"], false);
        let newest = &entries[0]["change"];
        assert!(newest.get("version").is_none());
        assert_eq!(newest["at"], 5 * DAY_MS + 5);
        assert_eq!(
            newest["actions"],
            json!([{"actionId": "treasury.disburse", "actor": "operator"}])
        );
        assert_eq!(
            newest["fields"],
            json!([{"property": "label", "masked": false, "before": 3, "after": 4}])
        );
        assert_eq!(
            (&newest["kind"], &newest["attribution"]),
            (&json!("changed"), &json!("recorded"))
        );
        assert_eq!(
            entries[1]["change"]["fields"],
            json!([
                {"property": "balance", "masked": true},
                {"property": "label", "masked": false, "before": 2, "after": 3}
            ])
        );
        let sent = full["entries"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|entry| entry["change"]["fields"].as_array().unwrap())
            .flat_map(|field| [&field["before"], &field["after"]])
            .collect::<Vec<_>>();
        assert!(!sent.contains(&&json!(70)) && !sent.contains(&&json!(71)));
        assert_eq!(entries[3]["change"]["kind"], "created");
        assert_eq!(entries[3]["change"]["attribution"], "none");
        assert_eq!(entries[3]["change"]["actions"], json!([]));

        let reduced = |day: &str| {
            json!({"objectType": "treasury.Vault", "id": "till", "day": day,
                "partial": true, "changedProperties": ["label"]})
        };
        let days = ["1970-01-06", "1970-01-03", "1970-01-01"].map(reduced);
        let shown = json!({"entries": days});
        assert_eq!(activity(&host, "operator", &till()).unwrap(), shown);
        let hidden_changes: [&[Revision]; 3] = [
            &[
                (0, "till", 1, 90),
                (2, "till", 2, 91),
                (5, "till", 3, 91),
                (5, "till", 4, 91),
            ],
            &[
                (0, "till", 1, 70),
                (2, "till", 2, 70),
                (3, "till", 2, 71),
                (5, "till", 4, 71),
                (9, "till", 4, 72),
            ],
            &[
                (0, "till", 1, 70),
                (1, "other", 5, 80),
                (2, "till", 2, 70),
                (5, "till", 4, 70),
            ],
        ];
        for revisions in hidden_changes {
            let host = revised(true, revisions);
            assert_eq!(activity(&host, "operator", &till()).unwrap(), shown);
        }
    }

    #[test]
    fn activity_filters_never_place_a_reduced_record_inside_a_day() {
        let host = revised(true, TILL);
        let days = |params| {
            let page = activity(&host, "operator", &params).unwrap();
            let entries = page["entries"].as_array().unwrap();
            entries
                .iter()
                .map(|entry| entry["day"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let from = |time: u64| ActivityParams {
            from: Some(time.to_string()),
            object_type: Some("treasury.Vault".into()),
            ..ActivityParams::default()
        };
        assert_eq!(days(from(5 * DAY_MS)), ["1970-01-06"]);
        assert_eq!(days(from(5 * DAY_MS + 1)), [""; 0]);
        for (actor, action_id) in [
            (Some("operator"), None),
            (None, Some("treasury.disburse")),
            (Some("auditor"), None),
        ] {
            let params = ActivityParams {
                actor: actor.map(Into::into),
                action_id: action_id.map(Into::into),
                ..ActivityParams::default()
            };
            assert_eq!(days(params), [""; 0]);
        }
        let until = ActivityParams {
            to: Some((5 * DAY_MS + 5).to_string()),
            ..till()
        };
        let page = activity(&host, "auditor", &until).unwrap();
        assert_eq!(page["entries"][0]["change"]["fields"][1]["after"], 3);
        assert_eq!(
            activity(
                &host,
                "operator",
                &ActivityParams {
                    id: Some("absent".into()),
                    ..till()
                }
            )
            .unwrap_err()
            .status,
            404
        );
    }

    #[test]
    fn activity_pages_join_into_the_same_list() {
        let host = revised(
            true,
            &[
                (0, "till", 1, 70),
                (1, "other", 5, 80),
                (2, "till", 2, 70),
                (2, "other", 6, 80),
                (5, "till", 3, 71),
                (5, "other", 7, 81),
                (5, "till", 4, 71),
            ],
        );
        for reader in ["auditor", "operator"] {
            let whole = activity(&host, reader, &ActivityParams::default()).unwrap();
            assert!(whole.get("nextCursor").is_none());
            let whole = whole["entries"].as_array().unwrap().clone();
            for limit in 1..=3 {
                let mut joined = Vec::new();
                let mut cursor = None;
                loop {
                    let page = activity(
                        &host,
                        reader,
                        &ActivityParams {
                            limit: Some(limit.to_string()),
                            cursor: cursor.take(),
                            ..ActivityParams::default()
                        },
                    )
                    .unwrap();
                    joined.extend(page["entries"].as_array().unwrap().iter().cloned());
                    cursor = page["nextCursor"].as_str().map(str::to_owned);
                    if cursor.is_none() || joined.len() > whole.len() {
                        break;
                    }
                }
                assert_eq!(joined, whole, "{reader} {limit}");
            }
            let first = activity(
                &host,
                reader,
                &ActivityParams {
                    limit: Some("1".into()),
                    ..ActivityParams::default()
                },
            )
            .unwrap();
            let reused = ActivityParams {
                cursor: first["nextCursor"].as_str().map(str::to_owned),
                ..till()
            };
            assert_eq!(activity(&host, reader, &reused).unwrap_err().status, 400);
        }
    }

    #[test]
    fn a_cursor_continues_only_from_a_listed_change() {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        let host = revised(
            true,
            &[(0, "till", 1, 70), (1, "other", 5, 80), (2, "till", 2, 70)],
        );
        let one = |reader: &str, cursor: Option<String>| {
            let asked = ActivityParams {
                limit: Some("1".into()),
                cursor,
                ..till()
            };
            activity(&host, reader, &asked)
        };
        let page = one("auditor", None).unwrap();
        let (listed, cursor) = (&page["entries"][0]["change"]["commit"], &page["nextCursor"]);
        let bytes = URL_SAFE_NO_PAD.decode(cursor.as_str().unwrap()).unwrap();
        let place = format!("2/{listed}/0/treasury.Vault/till");
        let header = bytes.strip_suffix(place.as_bytes()).unwrap();
        assert!(one("auditor", cursor.as_str().map(str::to_owned)).is_ok());
        let commit = listed.as_u64().unwrap();
        for other in [commit - 1, commit + 1] {
            let place = format!("2/{other}/0/treasury.Vault/till");
            let moved = URL_SAFE_NO_PAD.encode([header, place.as_bytes()].concat());
            let refused = one("auditor", Some(moved)).unwrap_err();
            assert_eq!(refused.status, 400);
        }
    }

    #[test]
    fn activity_keeps_changes_older_than_256_versions() {
        let revisions: Vec<Revision> = (1..=260).map(|label| (0, "till", label, 70)).collect();
        let host = revised(true, &revisions);
        let listed = |asked: &dyn Fn() -> ActivityParams| {
            let (mut versions, mut cursor) = (Vec::new(), None);
            loop {
                let page = activity(
                    &host,
                    "auditor",
                    &ActivityParams {
                        limit: Some("100".into()),
                        cursor,
                        ..asked()
                    },
                )
                .unwrap();
                assert!(page.get("truncated").is_none());
                versions.extend(
                    page["entries"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|entry| entry["id"] == "till")
                        .map(|entry| {
                            let fields = entry["change"]["fields"].as_array().unwrap();
                            let label = fields.iter().find(|field| field["property"] == "label");
                            label.unwrap()["after"].as_i64().unwrap()
                        }),
                );
                cursor = page["nextCursor"].as_str().map(str::to_owned);
                if cursor.is_none() {
                    break versions;
                }
            }
        };
        let every: Vec<i64> = (1..=260).rev().collect();
        assert_eq!(listed(&till), every);
        assert_eq!(listed(&ActivityParams::default), every);
    }

    #[test]
    fn a_list_does_not_tell_a_day_with_only_a_hidden_change_from_an_empty_day() {
        let mut revisions: Vec<Revision> = (1..=300).map(|label| (0, "till", label, 70)).collect();
        revisions.push((6, "till", 300, 71));
        let host = revised(true, &revisions);
        let listed = |day: u64| {
            let asked = ActivityParams {
                object_type: Some("treasury.Vault".into()),
                from: Some((day * DAY_MS).to_string()),
                to: Some(((day + 1) * DAY_MS).to_string()),
                ..ActivityParams::default()
            };
            activity(&host, "operator", &asked).unwrap()
        };
        assert_eq!(listed(6), json!({"entries": []}));
        assert_eq!(listed(6), listed(7));
        assert_eq!(listed(6), listed(3));
    }

    #[test]
    fn the_audit_permission_adds_who_and_when_but_no_protected_value() {
        let host = dev_host(revised_store(true, TILL), demo_scope(), AuditedTreasury).unwrap();
        let page = activity(&host, "supervisor", &till()).unwrap();
        let entries = page["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 4);
        for entry in entries {
            assert_eq!(entry["partial"], true);
            assert_eq!(entry["changedProperties"], json!(["label"]));
        }
        assert_eq!(entries[1]["change"]["actions"][0]["actor"], "operator");
        assert_eq!(entries[1]["change"]["at"], 5 * DAY_MS + 4);
        assert!(!page.to_string().contains("balance"));
        let other = activity(&host, "operator", &till()).unwrap();
        assert!(other["entries"][0].get("change").is_none());

        let unseen: &[Revision] = &[(0, "till", 1, 70), (3, "till", 1, 71)];
        let host = dev_host(revised_store(true, unseen), demo_scope(), AuditedTreasury).unwrap();
        let page = activity(&host, "supervisor", &till()).unwrap();
        let newest = &page["entries"][0];
        assert_eq!(newest["change"]["at"], 3 * DAY_MS + 3);
        assert_eq!(newest["change"]["actions"][0]["actor"], "operator");
        assert_eq!(newest["change"]["fields"], json!([]));
        assert!(!page.to_string().contains("balance"));
        let other = activity(&host, "operator", &till()).unwrap();
        assert_eq!(other["entries"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_change_reads_the_same_whether_or_not_a_hidden_property_changed_with_it() {
        let read = |balance: i64, actor: &str| {
            let changed: &[Revision] = &[
                (0, "till", 1, 70),
                (2, "till", 2, balance),
                (5, "till", 3, 70),
            ];
            let host = dev_host(revised_store(true, changed), demo_scope(), AuditedTreasury);
            activity(&host.unwrap(), actor, &till()).unwrap()
        };
        for actor in ["supervisor", "operator"] {
            assert_eq!(read(70, actor), read(71, actor), "{actor}");
        }
        assert_ne!(read(70, "auditor"), read(71, "auditor"));
    }

    struct Reserved;
    impl Authorizer for Reserved {
        fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
            TreasuryAuthz.authorize(request)
        }
        fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
            if request.access.resource().id == "other" {
                return Err(norn_api::authz::read_denied());
            }
            TreasuryAuthz.read(request)
        }
        fn reveal(&self, actor: &str, marking: &str) -> bool {
            TreasuryAuthz.reveal(actor, marking)
        }
        fn audits(&self, actor: &str) -> bool {
            actor == "supervisor"
        }
    }

    fn shared_change(changed: norn_cell::FactWriteRow) -> HostStore<NativeEngine> {
        shared_by(changed, [("kim", "till"), ("sam", "other")])
    }

    fn shared_by(
        changed: norn_cell::FactWriteRow,
        calls: [(&str, &str); 2],
    ) -> HostStore<NativeEngine> {
        let ty = norn_kernel::ACTION_CALL_TYPE;
        let mut store = revised_store(true, &[(0, "till", 1, 70), (1, "till", 2, 70)]);
        let first = store
            .read()
            .object(norn_cell::MAIN_WORLD, ty, "treasury.disburse/r3")
            .unwrap()
            .unwrap();
        let first = norn_kernel::ActionCallRecord::from_values(&first.values).unwrap();
        let call = |actor: &str, vault: &str| {
            let mut call = first.clone();
            actor.clone_into(&mut call.actor);
            call.object = norn_kernel::FactKey::new("treasury.Vault", vault);
            norn_cell::FactWriteRow::Put {
                object_type: ty.to_owned(),
                key: format!("treasury.disburse/{actor}"),
                values: call.to_values(),
            }
        };
        let mut rows = vec![changed];
        rows.extend(calls.map(|(actor, about)| call(actor, about)));
        store
            .commit(&writes("org_demo/dev".into(), 2 * DAY_MS, rows))
            .unwrap();
        store
    }

    #[test]
    fn a_change_names_every_recorded_action_the_reader_may_see() {
        let taken = |actor: &str| json!({"actionId": "treasury.disburse", "actor": actor});
        let named = |host: &DevHost<NativeEngine>, by: Option<&str>| {
            let asked = ActivityParams {
                actor: by.map(str::to_owned),
                ..till()
            };
            activity(host, "auditor", &asked).unwrap()["entries"][0]["change"].clone()
        };
        let vault = put_row(
            "treasury.Vault",
            "till",
            [("label", 3_i64.into()), ("balance", 70_i64.into())],
        );
        let open = dev_host(shared_change(vault.clone()), demo_scope(), TreasuryAuthz).unwrap();
        let change = named(&open, None);
        assert_eq!(change["attribution"], "recorded");
        assert_eq!(change["actions"], json!([taken("kim"), taken("sam")]));
        assert_eq!(named(&open, Some("sam")), change);

        let counted = put_row("treasury.Ledger", "l1", [("note", "counted".into())]);
        let filed = dev_host(shared_change(counted), demo_scope(), TreasuryAuthz).unwrap();
        let ledger = |actor: &str| {
            let asked = ActivityParams {
                object_type: Some("treasury.Ledger".into()),
                id: Some("l1".into()),
                ..ActivityParams::default()
            };
            activity(&filed, actor, &asked).unwrap()["entries"][0]["change"].clone()
        };
        assert_eq!(
            ledger("auditor")["actions"],
            json!([taken("kim"), taken("sam")])
        );
        let change = ledger("operator");
        assert_eq!(
            (&change["attribution"], &change["actions"]),
            (&json!("unclear"), &json!([]))
        );

        let reserved = dev_host(shared_change(vault), demo_scope(), Reserved).unwrap();
        let change = named(&reserved, None);
        assert_eq!(change["attribution"], "recorded");
        assert_eq!(change["actions"], json!([taken("kim")]));
        assert_eq!(named(&reserved, Some("kim")), change);
        assert_eq!(named(&reserved, Some("sam")), Value::Null);
    }

    #[test]
    fn a_reader_finds_their_own_action_beside_one_that_is_not_named() {
        let taken = |actor: &str| json!({"actionId": "treasury.disburse", "actor": actor});
        for calls in [
            [("kim", "other"), ("auditor", "other")],
            [("auditor", "other"), ("kim", "other")],
        ] {
            let store = || shared_by(labelled("treasury.Vault", "till", 3), calls);
            let both = calls.map(|(actor, _about)| taken(actor)).to_vec();
            let open = dev_host(store(), demo_scope(), TreasuryAuthz).unwrap();
            let reserved = dev_host(store(), demo_scope(), Reserved).unwrap();
            for (host, expected) in [(open, both), (reserved, vec![taken("auditor")])] {
                let page = activity(&host, "auditor", &till()).unwrap();
                let change = &page["entries"][0]["change"];
                assert_eq!(change["attribution"], "recorded");
                assert_eq!(change["actions"], Value::Array(expected.clone()));
                let asked = ActivityParams {
                    actor: Some("kim".into()),
                    ..till()
                };
                let found = activity(&host, "auditor", &asked).unwrap();
                let listed = !found["entries"].as_array().unwrap().is_empty();
                assert_eq!(listed, expected.len() == 2);
            }
        }
    }

    #[test]
    fn a_name_needs_every_value_unmarked_as_its_commit_left_it_and_now() {
        use norn_cell::engine::SqlEngine as _;
        for (then, now) in [(true, true), (true, false), (false, true), (false, false)] {
            let dir = tempfile::tempdir().unwrap();
            let open = || {
                NativeEngine::open(&dir.path().join("names.sqlite"), StoreOptions::default())
                    .unwrap()
            };
            let mut store = revised_store_on(
                open(),
                &revise_documents(true),
                &[(0, "till", 1, 70), (1, "till", 2, 70)],
            );
            let note = |key: &str, text: &str| {
                put_row("treasury.Ledger", key, [("note", text.to_owned().into())])
            };
            let (beside, (object_type, key, property)) = if then {
                (note("l2", "new"), ("treasury.Ledger", "l2", "note"))
            } else {
                let vault = labelled("treasury.Vault", "desk", 5);
                (vault, ("treasury.Vault", "desk", "balance"))
            };
            let call = call_by_kim(&store, "treasury.Ledger", "l1");
            let rows = vec![note("l1", "counted"), beside, call];
            store
                .commit(&writes("org_demo/dev".into(), 2 * DAY_MS, rows))
                .unwrap();
            let version = |store: &HostStore<NativeEngine>, ty: &str, id: &str| {
                store.read().version(norn_cell::MAIN_WORLD, ty, id).unwrap()
            };
            let left = version(&store, object_type, key);
            if then {
                let mut later =
                    writes("org_demo/dev".into(), 3 * DAY_MS, vec![note("l2", "later")]);
                if !now {
                    let till = version(&store, "treasury.Vault", "till");
                    later.marking_reads = vec![norn_kernel::FactExpectation {
                        key: norn_kernel::FactKey::new("treasury.Vault", "till"),
                        expected: norn_kernel::FactVersion(till),
                    }];
                }
                store.commit(&later).unwrap();
            } else if now {
                let engine = open();
                for lifted in [
                    "DELETE FROM _norn_marking_current WHERE object_type=?1 AND subject IN (SELECT subject FROM _norn_marking_subject WHERE object_type=?1 AND id=?2)",
                    "UPDATE _norn_marking_snapshot SET nonempty_slots=0 WHERE object_type=?1 AND id=?2 AND is_current=1",
                ] {
                    engine
                        .execute(lifted, &[object_type.into(), key.into()])
                        .unwrap();
                }
            }
            let unmarked = |version: Option<u64>| {
                store
                    .read()
                    .effective_markings(norn_cell::MAIN_WORLD, object_type, key, version)
                    .unwrap()
                    .unwrap()[property]
                    .is_empty()
            };
            assert_eq!((unmarked(Some(left)), unmarked(None)), (then, now));
            let host = dev_host(store, demo_scope(), TreasuryAuthz).unwrap();
            let asked = ActivityParams {
                object_type: Some("treasury.Ledger".into()),
                id: Some("l1".into()),
                ..ActivityParams::default()
            };
            let page = activity(&host, "operator", &asked).unwrap();
            let change = &page["entries"][0]["change"];
            let word = if then && now { "recorded" } else { "unclear" };
            assert_eq!(change["attribution"], word, "{then} {now}");
            let count = change["actions"].as_array().unwrap().len();
            assert_eq!(count, usize::from(then && now), "{then} {now}");
        }
    }

    #[hegel::test(crate::hegel_cases(16))]
    fn a_change_names_its_action_only_when_everything_written_with_it_is_readable(
        tc: hegel::TestCase,
    ) {
        let flag = || hegel::generators::booleans();
        let (beside, about) = (tc.draw(flag()), tc.draw(flag()));
        let (deleted, forked) = (tc.draw(flag()), tc.draw(flag()));
        let ty = norn_kernel::ACTION_CALL_TYPE;
        let vault = |key: &str, label: i64| {
            put_row(
                "treasury.Vault",
                key,
                [("label", label.into()), ("balance", 70_i64.into())],
            )
        };
        let ledger = put_row("treasury.Ledger", "l1", [("note", "aside".into())]);
        let mut store = revised_store(true, &[(0, "till", 1, 70), (1, "till", 2, 70)]);
        if forked {
            let head = store.verified_head().unwrap();
            store = store.fork("trial", &head).unwrap();
        }
        let first = store
            .read()
            .object(norn_cell::MAIN_WORLD, ty, "treasury.disburse/r3")
            .unwrap()
            .unwrap();
        let mut call = norn_kernel::ActionCallRecord::from_values(&first.values).unwrap();
        "kim".clone_into(&mut call.actor);
        call.object =
            norn_kernel::FactKey::new("treasury.Vault", if about { "other" } else { "till" });
        let recorded = norn_cell::FactWriteRow::Put {
            object_type: ty.to_owned(),
            key: "treasury.disburse/kim".to_owned(),
            values: call.to_values(),
        };
        let (aside, kind, key) = if beside {
            (vault("other", 9), "treasury.Vault", "other")
        } else {
            (ledger, "treasury.Ledger", "l1")
        };
        store
            .commit(&writes(
                "org_demo/dev".into(),
                2 * DAY_MS,
                vec![vault("till", 3), aside, recorded],
            ))
            .unwrap();
        if deleted {
            let gone = norn_cell::FactWriteRow::Delete {
                object_type: kind.to_owned(),
                key: key.to_owned(),
            };
            store
                .commit(&writes("org_demo/dev".into(), 3 * DAY_MS, vec![gone]))
                .unwrap();
        }
        let host = dev_host(store, demo_scope(), Reserved).unwrap();
        let change = activity(&host, "auditor", &till()).unwrap()["entries"][0]["change"].clone();
        let hidden = beside || about;
        let expected = if hidden {
            json!([])
        } else {
            json!([{"actionId": "treasury.disburse", "actor": "kim"}])
        };
        assert_eq!(change["actions"], expected);
        let word = if hidden { "unclear" } else { "recorded" };
        assert_eq!(change["attribution"], word);
        let audited = activity(&host, "supervisor", &till()).unwrap();
        assert_eq!(audited["entries"][0]["change"]["actions"], expected);
        for (actor, action_id) in [(Some("kim"), None), (None, Some("treasury.disburse"))] {
            let asked = ActivityParams {
                actor: actor.map(str::to_owned),
                action_id: action_id.map(str::to_owned),
                from: Some((2 * DAY_MS).to_string()),
                ..till()
            };
            let found = activity(&host, "auditor", &asked).unwrap();
            assert_eq!(found["entries"].as_array().unwrap().is_empty(), hidden);
        }
    }

    struct Labelled;
    impl norn_api::object_routes::ObjectAccess for Labelled {
        fn access(
            &self,
            scope: &norn_api::scope::CellScope,
            actor: &str,
            capability: norn_api::authz::ReadCapability,
            object_type: &str,
            row: Option<&norn_cell::ObjectRecord>,
        ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
            let mut request = super::super::hosted_read::Mapping.access(
                scope,
                actor,
                capability,
                object_type,
                row,
            )?;
            if let Some(label) = row
                .and_then(|row| row.values.get("label"))
                .and_then(RuntimeValue::as_i64)
            {
                request.resource_mut().attributes.insert(
                    "label".to_owned(),
                    norn_kernel::authz::AttrValue::Long(label),
                );
            }
            Ok(request)
        }
    }

    struct Shelved;
    impl Authorizer for Shelved {
        fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
            TreasuryAuthz.authorize(request)
        }
        fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
            let label = request.access.resource().attributes.get("label");
            if label == Some(&norn_kernel::authz::AttrValue::Long(9)) {
                return Err(read_denied());
            }
            TreasuryAuthz.read(request)
        }
        fn reveal(&self, actor: &str, marking: &str) -> bool {
            TreasuryAuthz.reveal(actor, marking)
        }
        fn audits(&self, actor: &str) -> bool {
            actor == "supervisor"
        }
    }

    fn call_by_kim(
        store: &HostStore<NativeEngine>,
        object_type: &str,
        key: &str,
    ) -> norn_cell::FactWriteRow {
        let ty = norn_kernel::ACTION_CALL_TYPE;
        let first = store
            .read()
            .object(norn_cell::MAIN_WORLD, ty, "treasury.disburse/r3")
            .unwrap()
            .unwrap();
        let mut call = norn_kernel::ActionCallRecord::from_values(&first.values).unwrap();
        "kim".clone_into(&mut call.actor);
        call.object = norn_kernel::FactKey::new(object_type, key);
        norn_cell::FactWriteRow::Put {
            object_type: ty.to_owned(),
            key: "treasury.disburse/kim".to_owned(),
            values: call.to_values(),
        }
    }

    fn labelled(object_type: &str, key: &str, label: i64) -> norn_cell::FactWriteRow {
        put_row(
            object_type,
            key,
            [("label", label.into()), ("balance", 70_i64.into())],
        )
    }

    fn named_by_kim(host: &DevHost<NativeEngine>, actor: &str, key: &str) -> bool {
        let page = get_activity(
            &host.reads(),
            &super::super::cell_fixture::demo_query(),
            Some(actor),
            &ActivityParams {
                id: Some(key.into()),
                ..till()
            },
            &Labelled,
        )
        .unwrap();
        let page = serde_json::to_value(page).unwrap();
        let change = page
            .pointer("/entries/0/change")
            .expect("the change is listed");
        let named = match change["attribution"].as_str() {
            Some("recorded") => true,
            Some("unclear") => false,
            other => panic!("{other:?}"),
        };
        let expected = if named {
            json!([{"actionId": "treasury.disburse", "actor": "kim"}])
        } else {
            json!([])
        };
        assert_eq!(change["actions"], expected);
        named
    }

    #[hegel::test(crate::hegel_cases(16))]
    fn a_name_needs_every_record_open_as_its_commit_left_it_and_now(tc: hegel::TestCase) {
        let label = || hegel::generators::booleans();
        let (left, now) = (tc.draw(label()), tc.draw(label()));
        let at = |open: bool| if open { 8 } else { 9 };
        let mut store = revised_store(true, &[(0, "till", 1, 70), (1, "till", 2, 70)]);
        let call = call_by_kim(&store, "treasury.Vault", "till");
        let together = vec![
            labelled("treasury.Vault", "till", 3),
            labelled("treasury.Vault", "other", at(left)),
            call,
        ];
        let later = vec![labelled("treasury.Vault", "other", at(now))];
        for (day, rows) in [(2_u64, together), (3, later)] {
            store
                .commit(&writes(
                    "org_demo/dev".into(),
                    day.saturating_mul(DAY_MS),
                    rows,
                ))
                .unwrap();
        }
        let host = dev_host(store, demo_scope(), Shelved).unwrap();
        for actor in ["auditor", "supervisor"] {
            assert_eq!(named_by_kim(&host, actor, "till"), left && now, "{actor}");
        }
    }

    fn linked_documents() -> Vec<Value> {
        let mut docs = revise_documents(true);
        let mut safe = docs[2].clone();
        safe["artifactId"] = json!("treasury.Safe.entity");
        safe["name"] = json!("Safe");
        for (pointer, properties) in [
            ("/payload/objectType", json!([])),
            ("/payload/extensions/norn.v2~11.0.0/object", json!({})),
        ] {
            let object = safe
                .pointer_mut(pointer)
                .and_then(Value::as_object_mut)
                .unwrap();
            object.remove("implements");
            object.insert("name".into(), json!("treasury.Safe"));
            object.insert("extends".into(), json!("treasury.Vault"));
            object.insert("properties".into(), properties);
        }
        let cardinality = json!({"from": "many", "required": false, "to": "one"});
        docs[2]["payload"]["objectType"]["links"] =
            json!([{"id": "ledger", "target": "treasury.Ledger", "cardinality": cardinality}]);
        *docs[2]
            .pointer_mut("/payload/extensions/norn.v2~11.0.0/object")
            .and_then(Value::as_object_mut)
            .unwrap()
            .entry("links")
            .or_insert(Value::Null) =
            json!({"ledger": {"target": "treasury.Ledger", "cardinality": cardinality}});
        docs.push(safe);
        docs
    }

    fn ledger_link(target: &str, present: bool) -> norn_cell::LinkChange {
        let (object_type, link) = ("treasury.Vault".to_owned(), "ledger".to_owned());
        let (source, target) = ("other".to_owned(), target.to_owned());
        let target_type = Some("treasury.Ledger".to_owned());
        if present {
            norn_cell::LinkChange::Add {
                object_type,
                link,
                source,
                target,
                values: BTreeMap::new(),
                target_type,
            }
        } else {
            norn_cell::LinkChange::Remove {
                object_type,
                link,
                source,
                target,
                target_type,
            }
        }
    }

    #[test]
    fn a_moved_link_hides_a_name_only_where_marked_links_are_held() {
        for case in 0_u8..32 {
            moved_link([1, 2, 4, 8, 16].map(|bit| case & bit != 0));
        }
    }

    fn moved_link([removed, again, deleted, held, here]: [bool; 5]) {
        use norn_cell::engine::SqlEngine as _;
        let dir = tempfile::tempdir().unwrap();
        let open = || {
            NativeEngine::open(&dir.path().join("links.sqlite"), StoreOptions::default()).unwrap()
        };
        let mut store = revised_store_on(
            open(),
            &linked_documents(),
            &[(0, "till", 1, 70), (1, "till", 2, 70)],
        );
        let link = |present: bool| ledger_link("l2", present);
        let rows = vec![
            labelled("treasury.Vault", "desk", 3),
            labelled("treasury.Safe", "spare", 8),
            put_row("treasury.Ledger", "l2", [("note", "new".into())]),
            call_by_kim(&store, "treasury.Vault", "spare"),
        ];
        let gone = norn_cell::FactWriteRow::Delete {
            object_type: "treasury.Safe".to_owned(),
            key: "spare".to_owned(),
        };
        let commits = [
            (rows, vec![link(true)]),
            (vec![], vec![link(false)]),
            (vec![], vec![link(true)]),
            (vec![gone], vec![]),
        ];
        let wanted = [true, removed, removed && again, deleted];
        for (day, ((rows, links), wanted)) in (2_u64..).zip(commits.into_iter().zip(wanted)) {
            if wanted {
                let mut batch = writes("org_demo/dev".into(), day.saturating_mul(DAY_MS), rows);
                batch.links = links;
                store.commit(&batch).unwrap();
            }
        }
        if held {
            let (source, target) = if here {
                ("other", "l2")
            } else {
                ("elsewhere", "l9")
            };
            open()
                .execute(
                    "INSERT INTO _norn_link_markings (world, link_table, source, target, markings) SELECT DISTINCT world, link_table, ?1, ?2, '[\"treasury.balance\"]' FROM _norn_link_version WHERE link='ledger'",
                    &[source.into(), target.into()],
                )
                .unwrap();
        }
        let host = dev_host(store, demo_scope(), Shelved).unwrap();
        for actor in ["auditor", "supervisor"] {
            let expected = !held || (!removed && (!here || actor == "auditor"));
            assert_eq!(
                named_by_kim(&host, actor, "desk"),
                expected,
                "{actor} {removed} {again} {deleted} {held} {here}"
            );
        }
    }

    #[test]
    fn a_name_needs_the_markings_of_the_action_record() {
        for links in [
            [None; 3],
            [None, Some(true), None],
            [None, Some(true), Some(false)],
            [Some(true), Some(false), None],
        ] {
            for marked in [false, true] {
                named_by_its_record(links, marked);
            }
        }
    }

    fn mark_the_call(engine: &NativeEngine) {
        use norn_cell::engine::SqlEngine as _;
        let values = [
            norn_kernel::ACTION_CALL_TYPE.into(),
            "treasury.disburse/kim".into(),
            json!(["treasury.balance"]).to_string().into(),
        ];
        for (sql, count) in [
            (
                "INSERT OR IGNORE INTO _norn_marking_subject (world, object_type, id) SELECT world, object_type, id FROM _norn_marking_snapshot WHERE object_type=?1 AND id=?2 AND is_current=1",
                2,
            ),
            (
                "INSERT INTO _norn_marking_current (world, object_type, subject, property, version, markings) SELECT s.world, s.object_type, m.subject, '', s.version, ?3 FROM _norn_marking_snapshot AS s JOIN _norn_marking_subject AS m ON m.world=s.world AND m.object_type=s.object_type AND m.id=s.id WHERE s.object_type=?1 AND s.id=?2 AND s.is_current=1",
                3,
            ),
            (
                "INSERT INTO _norn_marking_version (world, object_type, subject, property, version, markings) SELECT s.world, s.object_type, m.subject, '', s.version, ?3 FROM _norn_marking_snapshot AS s JOIN _norn_marking_subject AS m ON m.world=s.world AND m.object_type=s.object_type AND m.id=s.id WHERE s.object_type=?1 AND s.id=?2 AND s.is_current=0",
                3,
            ),
            (
                "UPDATE _norn_marking_snapshot SET nonempty_slots=nonempty_slots+1 WHERE object_type=?1 AND id=?2",
                2,
            ),
        ] {
            engine.execute(sql, &values[..count]).unwrap();
        }
    }

    fn only_the_call_is_marked(store: &HostStore<NativeEngine>, marked: bool) {
        let read = store.read();
        let call = norn_kernel::ACTION_CALL_TYPE;
        for (ty, key, expected) in [
            (call, "treasury.disburse/kim", marked),
            ("treasury.Ledger", "l1", false),
        ] {
            let version = Some(read.version(norn_cell::MAIN_WORLD, ty, key).unwrap());
            let marks = read
                .fact_occurrence_markings(norn_cell::MAIN_WORLD, ty, key, version)
                .unwrap()
                .unwrap();
            assert_eq!(marks.contains("treasury.balance"), expected, "{ty}");
            if ty != call {
                let fields = read
                    .effective_markings(norn_cell::MAIN_WORLD, ty, key, version)
                    .unwrap()
                    .unwrap();
                let note = &fields["note"];
                assert!(!note.iter().any(|mark| mark == "treasury.balance"));
            }
        }
    }

    fn named_by_its_record(links: [Option<bool>; 3], marked: bool) {
        let dir = tempfile::tempdir().unwrap();
        let open = || {
            NativeEngine::open(&dir.path().join("record.sqlite"), StoreOptions::default()).unwrap()
        };
        let mut store = revised_store_on(
            open(),
            &linked_documents(),
            &[(0, "till", 1, 70), (1, "till", 2, 70)],
        );
        let counted = put_row("treasury.Ledger", "l1", [("note", "counted".into())]);
        let taken = vec![counted, call_by_kim(&store, "treasury.Ledger", "l1")];
        for (day, (rows, link)) in (2_u64..).zip([vec![], taken, vec![]].into_iter().zip(links)) {
            if rows.is_empty() && link.is_none() {
                continue;
            }
            let mut batch = writes("org_demo/dev".into(), day.saturating_mul(DAY_MS), rows);
            batch.links = link
                .map(|present| ledger_link("l1", present))
                .into_iter()
                .collect();
            store.commit(&batch).unwrap();
        }
        if marked {
            mark_the_call(&open());
        }
        only_the_call_is_marked(&store, marked);
        let host = dev_host(store, demo_scope(), Shelved).unwrap();
        let moved = links[1].is_some();
        for (actor, expected) in [
            ("kim", true),
            ("auditor", true),
            ("operator", !marked && !moved),
            ("supervisor", !marked || !moved),
        ] {
            let asked = ActivityParams {
                object_type: Some("treasury.Ledger".into()),
                id: Some("l1".into()),
                ..ActivityParams::default()
            };
            let page = activity(&host, actor, &asked).unwrap();
            let change = &page["entries"][0]["change"];
            let word = if expected { "recorded" } else { "unclear" };
            assert_eq!(change["attribution"], word, "{actor} {links:?} {marked}");
            let count = change["actions"].as_array().unwrap().len();
            assert_eq!(count, usize::from(expected), "{actor} {links:?} {marked}");
        }
    }

    #[hegel::test(crate::hegel_cases(24))]
    fn a_partial_history_is_a_function_of_the_visible_changes(tc: hegel::TestCase) {
        let days = || crate::ints::<u64>(0, 58);
        let visible: Vec<u64> = tc.draw(hegel::generators::vecs(days()).max_size(48));
        let hidden: Vec<u64> = tc.draw(hegel::generators::vecs(days()).max_size(8));
        let mut events: Vec<(u64, bool)> = visible.iter().map(|day| (*day, false)).collect();
        events.extend(hidden.iter().map(|day| (*day, true)));
        if tc.draw(hegel::generators::booleans()) {
            events.reverse();
        }
        events.sort_by_key(|(day, _)| *day);
        let (mut label, mut balance) = (1, 1);
        let mut revisions: Vec<Revision> = vec![(0, "till", label, balance)];
        let mut expected = vec![json!(["balance", "label"])];
        for (day, protected) in events {
            if protected {
                balance = i64::saturating_add(balance, 1);
                expected.push(json!(["balance"]));
            } else {
                label = i64::saturating_add(label, 1);
                expected.push(json!(["label"]));
            }
            revisions.push((day, "till", label, balance));
        }
        let host = revised(true, &revisions);
        let shown: std::collections::BTreeSet<u64> = visible.into_iter().chain([0]).collect();
        let names: Vec<String> = shown
            .iter()
            .rev()
            .take(32)
            .map(|day| match day {
                0..=30 => format!("1970-01-{:02}", day.saturating_add(1)),
                _ => format!("1970-02-{:02}", day.saturating_sub(30)),
            })
            .collect();
        assert_eq!(
            history(&host, "operator"),
            partial(&names, shown.len() > 32)
        );
        expected.reverse();
        expected.truncate(32);
        assert_eq!(changed(&history(&host, "auditor")), expected);
    }
}

#[cfg(feature = "native")]
#[test]
fn malformed_receipt_key_refuses_startup_before_pack_install()
-> Result<(), Box<dyn std::error::Error>> {
    use norn_api::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalCell, LocalCellPacks};
    use norn_cell::{
        HostStore, StoreOptions,
        engine::{NativeEngine, SqlEngine},
    };
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cell.db");
    let open = |packs: &LocalCellPacks<'_>| {
        LocalCell::open_wal_file(&path, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, packs)
    };
    let initial = open(&LocalCellPacks::default()).map_err(refused)?;
    let version = initial
        .active_definitions_version()
        .map_err(refused)?
        .ok_or("no base")?;
    drop(initial);
    let artifacts = [serde_json::value::to_raw_value(&serde_json::json!({
        "irVersion":"0.1","artifactId":"demo.Note.entity","kind":"entity","namespace":"demo",
        "name":"Note","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},
        "dependencies":[],"provenance":{"source":"authoring_sdk"},
        "payload":{"entityVersion":"2.0","objectType":{"name":"demo.Note","properties":[{"id":"id","type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["id"]}]}}
    }))?];
    let packs = LocalCellPacks {
        app_artifacts: &artifacts,
        ..LocalCellPacks::default()
    };
    let engine = NativeEngine::open(&path, StoreOptions::default())?;
    engine.execute(
        "UPDATE _norn_meta SET value='zz' WHERE key='private:receipt-handle:v1'",
        &[],
    )?;
    assert!(
        LocalCell::open_engine(engine, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs, None).is_err()
    );
    assert!(open(&packs).is_err());
    let engine = NativeEngine::open(&path, StoreOptions::default())?;
    assert_eq!(
        HostStore::read_active_definitions(&engine)?
            .ok_or("no definitions")?
            .version,
        version
    );
    engine.execute(
        "DELETE FROM _norn_meta WHERE key='private:receipt-handle:v1'",
        &[],
    )?;
    drop(engine);
    let updated = open(&packs).map_err(refused)?;
    assert_eq!(
        updated.active_definitions_version().map_err(refused)?,
        Some(version + 1)
    );
    Ok(())
}

#[cfg(feature = "native")]
#[test]
fn large_startup_definition_upgrade_reopens_after_restart() -> Result<(), Box<dyn std::error::Error>>
{
    use norn_api::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalCell, LocalCellPacks};

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cell.db");
    let small = [serde_json::value::to_raw_value(&serde_json::json!({
        "irVersion":"0.1","artifactId":"demo.Note.entity","kind":"entity","namespace":"demo",
        "name":"Note","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},
        "dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"note.ts"},
        "payload":{"entityVersion":"2.0","objectType":{"name":"demo.Note","properties":[{"id":"id","type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["id"]}]}}
    }))?];
    let large = [serde_json::value::to_raw_value(&serde_json::json!({
        "irVersion":"0.1","artifactId":"demo.Note.entity","kind":"entity","namespace":"demo",
        "name":"Note","version":"1.0.1","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},
        "dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"x".repeat(4_200_000)},
        "payload":{"entityVersion":"2.0","objectType":{"name":"demo.Note","properties":[{"id":"id","type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["id"]}]}}
    }))?];
    let open = |app_artifacts: &[Box<serde_json::value::RawValue>]| {
        LocalCell::open_wal_file(
            &path,
            demo_scope(),
            DEFAULT_LOCAL_CLOCK_MS,
            &LocalCellPacks {
                app_artifacts,
                ..LocalCellPacks::default()
            },
        )
    };

    let first = open(&small).map_err(refused)?;
    let first_version = first
        .active_definitions_version()
        .map_err(refused)?
        .ok_or("no active definitions")?;
    drop(first);

    let upgraded = open(&large).map_err(refused)?;
    assert_eq!(
        upgraded.active_definitions_version().map_err(refused)?,
        first_version.checked_add(1)
    );
    drop(upgraded);

    let reopened = open(&large).map_err(refused)?;
    assert_eq!(
        reopened.active_definitions_version().map_err(refused)?,
        first_version.checked_add(1)
    );
    Ok(())
}
