#![cfg(not(target_arch = "wasm32"))]
pub(super) use crate::cell_fixture::demo_scope;
use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, read_denied};
use norn_api::question_routes::{QuestionRuntime, QuestionSnapshot};
use norn_api::{refusal::Refusal, scope::CellScope};
use norn_cell::{HostStore, ObjectRecord, engine::SqlEngine, flow_run::RunStarter};
use norn_checker::metric::compute::QuestionPlan;
use norn_kernel::{
    ActionAuthzRequest as Act, ActionDenial, ActionReadAuthzRequest as Read,
    ActionReadTypeAuthzRequest as ReadType,
};
pub(super) fn refused(Refusal { code, message, .. }: Refusal) -> Box<dyn std::error::Error> {
    format!("{code}: {message}").into()
}
/// Every caller is a verified, accountable picker; no question is disclosed.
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
impl<E: SqlEngine> QuestionRuntime<E> for Floor {
    fn plan(&self, _: &str) -> Result<QuestionPlan, Refusal> {
        Err(read_denied())
    }
    fn snapshot(
        &self,
        _: &HostStore<E>,
        _: &QuestionPlan,
        _: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        Err(read_denied())
    }
    fn access(
        &self,
        _: &CellScope,
        _: &str,
        _: &str,
        _: ReadCapability,
        _: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        Err(read_denied())
    }
    fn min_disclosed_bucket(&self) -> usize {
        3
    }
    fn handle_key(&self) -> &[u8] {
        &[7; 32]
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
        fn read(&self, _: &ReadRequest<'_>) -> Result<(), Refusal> {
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
            for actor in ["a", "b", "a"] {
                let [rev, band, whole] = g.of(actor);
                let ok = rev || (raw == 0 && (whole || (band && !export)));
                match norn_api::view_routes::query_view(&host, (&q, Some(actor)), "hr.v", None, m) {
                    Err(e) if !ok => {
                        assert_eq!((e.status, e.code.as_str()), (403, "view.withheld"));
                    }
                    Err(e) => assert!(raw == 3 && e.code != "view.withheld", "{e:?}"),
                    Ok(ans) => {
                        assert!(ok, "{actor} read a withheld view");
                        if raw == 3 {
                            continue;
                        }
                        let want: Vec<_> = ppl
                            .into_iter()
                            .filter(|p| raw != 2 || p.2 >= 100_000)
                            .collect();
                        assert_eq!(ans.rows.len(), want.len(), "{actor}");
                        for (row, (_, d, s)) in ans.rows.iter().zip(want) {
                            let got = (
                                row.get("dept").and_then(Value::as_str),
                                row.get("high").and_then(Value::as_bool),
                                row.get("salary").and_then(Value::as_i64),
                            );
                            assert_eq!(got, (Some(d), Some(s >= 100_000), (raw == 1).then_some(s)));
                        }
                    }
                }
            }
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
    use super::super::cell_fixture::{demo_query, dev_host, put_row, writes};
    use super::super::{hosted_read::Mapping, query_support::governed::GovernedCommit as _};
    use super::{Floor, demo_scope};
    use norn_api::actions::{
        ActionAnswer, ActionCallOutcome as O, ActionQuery, ActionReceipt, ActionRequest,
        call_action,
    };
    use norn_api::{
        authz::{AccessRequest, Authorizer, ReadRequest},
        host::DevHost,
        object_routes::{get_object, get_queried_object},
        refusal::Refusal,
    };
    use norn_cell::engine::NativeEngine;
    use norn_ir::{ArtifactEnvelope, RuntimeValue};
    use norn_kernel::{
        ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
        LogicalTime,
    };
    use serde_json::{Value, json};
    type H = DevHost<NativeEngine>;
    fn deny_zero_vault(
        ty: &str,
        vals: Option<&std::collections::BTreeMap<String, RuntimeValue>>,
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
    fn host_with(bal: i64, implicit: bool) -> H {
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
        let arts: Vec<ArtifactEnvelope> = serde_json::from_value(docs.clone().into()).expect("a");
        let mut s = super::super::action_cell::admitted_store(&docs, |m| {
            norn_api::action_admission::prepare_action_model_for(m, &arts)
        });
        let rows = vec![
            put_row("treasury.Ledger", "l1", [("note", "ops".into())]),
            put_row(
                "treasury.Vault",
                "v1",
                [("label", "main".into()), ("balance", bal.into())],
            ),
        ];
        s.commit(&writes("org_demo/dev".into(), 2, rows))
            .expect("seed");
        dev_host(s, demo_scope(), TreasuryAuthz).expect("host")
    }
    fn disburse_input(amount: i64) -> RuntimeValue {
        serde_json::from_value(
            json!({"ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": amount}}),
        )
        .expect("i")
    }
    fn disburse(h: &H, actor: &str, key: &str, amount: i64) -> Result<ActionReceipt, Refusal> {
        let q = ActionQuery {
            org_id: Some("org_demo".into()),
            environment_id: Some("dev".into()),
            version: None,
        };
        let req = ActionRequest {
            input: disburse_input(amount),
            idempotency_key: key.into(),
            trace: None,
        };
        match call_action(
            h,
            &q,
            Some(actor),
            "treasury.disburse",
            &req,
            &Floor,
            LogicalTime::from_millis(10_000),
        )? {
            ActionAnswer::Receipt(r) => Ok(r),
            ActionAnswer::Pending(_) => panic!("unexpected pending"),
        }
    }
    fn vault(h: &H, a: &str) -> Value {
        let r = get_queried_object(h, &demo_query(), Some(a), "treasury.Vault", "v1", &Mapping)
            .expect("v");
        serde_json::to_value(r).expect("j")
    }
    fn call_row(h: &H, a: &str) -> Result<norn_api::privacy::DisclosedObject, Refusal> {
        get_object(
            h,
            &demo_query(),
            Some(a),
            "norn.ActionCall",
            "treasury.disburse/k1",
            &Mapping,
        )
    }
    fn jstr(v: &impl serde::Serialize) -> String {
        serde_json::to_string(v).unwrap()
    }
    fn err_pair(r: Result<ActionReceipt, Refusal>) -> (u16, String) {
        let e = r.unwrap_err();
        (e.status, e.code)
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
        let want = if imp {
            "core.out_of_range"
        } else {
            "treasury.insufficient_funds"
        };
        let (ch, rh) = (host_with(hi, imp), host_with(lo, imp));
        let (c1, r1) = (
            disburse(&ch, "operator", "k1", amt).unwrap(),
            disburse(&rh, "operator", "k1", amt).unwrap(),
        );
        assert_eq!(
            (
                c1.outcome,
                c1.version,
                c1.receipt.commit_seq,
                c1.receipt.recorded_at_ms
            ),
            (O::Accepted, 0, 0, 0)
        );
        let j1 = jstr(&c1);
        assert_eq!(j1, jstr(&r1));
        assert_eq!(jstr(&disburse(&ch, "operator", "k1", amt).unwrap()), j1);
        assert_eq!(jstr(&disburse(&rh, "operator", "k1", amt).unwrap()), j1);
        let alt = amt.saturating_add(1);
        assert_eq!(
            err_pair(disburse(&ch, "operator", "k1", alt)),
            err_pair(disburse(&rh, "operator", "k1", alt))
        );
        assert_eq!(vault(&ch, "operator"), vault(&rh, "operator"));
        assert_eq!(
            vault(&ch, "auditor")["values"]["balance"],
            json!(hi.saturating_sub(amt))
        );
        assert_eq!(vault(&rh, "auditor")["values"]["balance"], json!(lo));
        for h in [&ch, &rh] {
            assert_eq!(call_row(h, "operator").unwrap_err().status, 404);
            assert!(call_row(h, "auditor").is_ok());
        }
        let ok = disburse(&ch, "auditor", "k2", amt).unwrap();
        assert!(ok.outcome == O::Committed && ok.version > 0 && ok.receipt.commit_seq > 0);
        assert_eq!(
            err_pair(disburse(&rh, "auditor", "k2", amt)),
            (422, want.into())
        );
        assert_eq!(vault(&ch, "operator"), vault(&rh, "operator"));
        assert_eq!(
            err_pair(disburse(&rh, "auditor", "k2", amt)),
            (422, want.into())
        );
        let k2_op = err_pair(disburse(&ch, "operator", "k2", amt));
        assert_eq!(k2_op, (409, "action.idempotency_conflict".into()));
        assert_eq!(k2_op, err_pair(disburse(&rh, "operator", "k2", amt)));
        let rem = hi.saturating_sub(amt.saturating_mul(2));
        assert_eq!(
            jstr(&disburse(&ch, "operator", "k3", rem).unwrap()),
            jstr(&disburse(&rh, "operator", "k3", rem).unwrap())
        );
        assert_eq!(vault(&ch, "auditor")["values"]["balance"], json!(rem));
    }
}
