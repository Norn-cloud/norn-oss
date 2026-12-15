#![cfg(not(target_arch = "wasm32"))]

use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, read_denied};
use norn_api::question_routes::{QuestionRuntime, QuestionSnapshot};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_cell::engine::SqlEngine;
use norn_cell::flow_run::RunStarter;
use norn_cell::{HostStore, ObjectRecord};
use norn_checker::metric::compute::QuestionPlan;
use norn_kernel::ActionReadTypeAuthzRequest as ReadType;
use norn_kernel::{ActionAuthzRequest as Act, ActionDenial, ActionReadAuthzRequest as Read};

pub(super) use crate::cell_fixture::demo_scope;
pub(super) fn refused(Refusal { code, message, .. }: Refusal) -> Box<dyn std::error::Error> {
    format!("{code}: {message}").into()
}

/// Every caller is a verified, accountable picker; no question is disclosed.
pub(super) struct Floor;
impl Authorizer for Floor {
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        request.actor.map(|_| ()).ok_or_else(read_denied)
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
        let (subject, kind, table) = (actor.to_owned(), "user".into(), "stock.floor".into());
        Some(RunStarter {
            accountable_person: Some(subject.clone()),
            subject,
            actor_kind: kind,
            roles: vec!["picker".to_owned()],
            role_table: table,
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
    use hegel::generators as gs;
    use norn_api::authz::{AccessRequest, Authorizer, ReadRequest};
    use norn_api::refusal::Refusal;
    use norn_cell::engine::NativeEngine;
    use norn_ir::ArtifactEnvelope;
    use serde_json::{Value, json};

    use super::super::query_support::governed::GovernedCommit as _;
    use super::demo_scope;

    const SCOPE: &str = "org_demo/dev";

    #[derive(Clone, Copy)]
    struct Grants([[bool; 3]; 2]);
    impl Grants {
        fn of(self, actor: &str) -> [bool; 3] {
            let [a, b] = self.0;
            if actor == "b" { b } else { a }
        }
    }
    impl Authorizer for Grants {
        fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn read(&self, _: &ReadRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn reveal(&self, actor: &str, marking: &str) -> bool {
            self.of(actor)[0] && marking == "pii.salary"
        }
        fn declassify(&self, actor: &str, marking: &str) -> bool {
            let [_, band, whole] = self.of(actor);
            (band && marking == "pii.salary/band") || (whole && marking == "pii.salary")
        }
    }

    fn hr_docs(purpose: &str, raw_use: u8) -> Vec<Value> {
        let ext = "norn.v2/1.0.0";
        let txt = json!({"kind": "text", "maxBytes": 64});
        let int_ty = json!({"kind": "int", "lo": 0, "hi": 1_000_000});
        let slice = json!([{"key": "triggerObject", "name": "emp", "objectType": "hr.Employee"}]);
        let ge = vec![
            json!({"id": 0, "ty": int_ty, "op": {"kind": "read", "path": {"alias": "emp", "property": "salary"}}}),
            json!({"id": 1, "ty": {"kind": "int", "lo": 100_000, "hi": 100_000}, "op": {"kind": "const", "value": {"kind": "int", "value": 100_000}}}),
            json!({"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}),
        ];
        let raw_filter = json!({"ruleId": "hr.raw_filter", "ruleVersion": "3", "params": {}, "output": {"kind": "bool"}, "slice": slice, "program": {"params": [], "body": {"lets": ge, "result": 2}}});
        let mut lets = ge;
        lets.push(json!({"id": 3, "ty": {"kind": "bool"}, "op": {"kind": "declassify", "value": 2, "rule": format!("pii.salary/{purpose}")}}));
        let band = json!({"ruleId": format!("hr.{purpose}"), "ruleVersion": "3", "params": {}, "output": {"kind": "bool"}, "slice": slice, "program": {"params": [], "body": {"lets": lets, "result": 3}}});
        let mut select = vec![
            json!({"name": "dept", "ty": txt, "value": {"kind": "field", "path": {"property": "dept"}}}),
            json!({"name": "high", "ty": {"kind": "bool"}, "value": {"kind": "computed", "rule": band}}),
        ];
        if raw_use == 1 {
            select.push(json!({"name": "salary", "ty": int_ty, "value": {"kind": "field", "path": {"property": "salary"}}}));
        }
        let filter = if raw_use == 2 {
            raw_filter
        } else {
            Value::Null
        };
        let group_by = if raw_use == 3 {
            json!(["salary"])
        } else {
            json!([])
        };
        let view = json!({"viewId": "hr.v", "from": "hr.Employee", "filter": filter, "groupBy": group_by, "select": select, "orderBy": [{"column": "dept", "direction": "asc"}], "defaultLimit": 10, "maxLimit": 100});
        let markings = json!({"artifactId": "hr.markings.entity", "dependencies": [], "irVersion": "0.1", "kind": "entity", "lifecycle": "draft", "name": "markings", "namespace": "hr", "payload": {"entityVersion": "2.0", "markings": [{"id": "pii.salary", "label": "Salary", "severity": "high", "category": "pii", "mask": {"kind": "null"}}]}, "provenance": {"source": "authoring_sdk"}, "scope": {"environmentId": "dev", "orgId": "org_demo"}, "version": "1.0.0"});
        let entity = json!({"artifactId": "hr.Employee.entity", "dependencies": [], "irVersion": "0.1", "kind": "entity", "lifecycle": "draft", "name": "Employee", "namespace": "hr", "payload": {"entityVersion": "2.0", "objectType": {"name": "hr.Employee", "properties": [{"id": "dept", "type": {"kind": "text"}}, {"id": "salary", "type": {"kind": "integer"}, "markings": ["pii.salary"]}]}, "extensions": {ext: {"object": {"name": "hr.Employee", "version": "1.0.0", "properties": {"dept": {"type": txt}, "salary": {"type": int_ty, "markings": ["pii.salary"]}}}, "views": [view]}}}, "provenance": {"source": "authoring_sdk"}, "scope": {"environmentId": "dev", "orgId": "org_demo"}, "version": "1.0.0"});
        vec![markings, entity]
    }

    #[hegel::test(crate::hegel_cases(8))]
    fn a_view_answers_iff_reveal_or_a_granted_declassify_covers_every_salary_read(
        tc: hegel::TestCase,
    ) {
        let grants = Grants(std::array::from_fn(|_| {
            std::array::from_fn(|_| tc.draw(gs::booleans()))
        }));
        let (export, raw_use) = (tc.draw(gs::booleans()), tc.draw(crate::ints::<u8>(0, 3)));
        let salaries: [i64; 2] = std::array::from_fn(|_| tc.draw(crate::ints(0, 1_000_000)));
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            let docs = hr_docs(if export { "export" } else { "band" }, raw_use);
            let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(docs.clone().into())?;
            let model =
                norn_api::kernel_set::kernel_model(&artifacts).map_err(|e| format!("{e:?}"))?;
            let installed =
                super::super::cell_fixture::retained(serde_json::to_string(&docs)?, "hr-v1", 1);
            let engine = NativeEngine::open_in_memory()?;
            let mut store = HostStore::provision_definitions(engine, model, &installed, SCOPE)?;
            let people = [("e1", "eng", salaries[0]), ("e2", "sales", salaries[1])];
            let rows: Vec<_> = people
                .map(|(k, d, s)| {
                    super::super::cell_fixture::put_row(
                        "hr.Employee",
                        k,
                        [("dept", d.into()), ("salary", s.into())],
                    )
                })
                .into();
            store.commit(&super::super::cell_fixture::writes(SCOPE.into(), 2, rows))?;
            let host = super::super::cell_fixture::dev_host(store, demo_scope(), grants)?;
            let query = super::super::cell_fixture::demo_query();
            for actor in ["a", "b", "a"] {
                let [reveal, band, whole] = grants.of(actor);
                let answers = reveal || (raw_use == 0 && (whole || (band && !export)));
                let mapping = &super::super::hosted_read::Mapping;
                let res = norn_api::view_routes::query_view(
                    &host,
                    (&query, Some(actor)),
                    "hr.v",
                    None,
                    mapping,
                );
                match res {
                    Err(err) if !answers => {
                        let got = (err.status, err.code.as_str());
                        assert_eq!(got, (403, "view.withheld"), "{actor}: {err:?}");
                    }
                    Err(err) => assert!(raw_use == 3 && err.code != "view.withheld", "{err:?}"),
                    Ok(answered) => {
                        assert!(answers, "{actor} read a withheld view");
                        if raw_use == 3 {
                            continue;
                        }
                        let kept = people
                            .into_iter()
                            .filter(|p| raw_use != 2 || p.2 >= 100_000);
                        let want: Vec<_> = kept.map(|(_, dept, salary)| (dept, salary)).collect();
                        assert_eq!(answered.rows.len(), want.len(), "{actor}");
                        for (row, (dept, salary)) in answered.rows.iter().zip(want) {
                            let shown = row.get("salary").and_then(Value::as_i64);
                            let got = (row["dept"].as_str(), row["high"].as_bool(), shown);
                            let high = Some(salary >= 100_000);
                            assert_eq!(got, (Some(dept), high, (raw_use == 1).then_some(salary)));
                        }
                    }
                }
            }
            Ok(())
        };
        check().expect("view clearance");
    }
}

mod confidential_outcome {
    use norn_api::actions::{
        ActionAnswer, ActionCallOutcome, ActionQuery, ActionReceipt, ActionRequest, call_action,
    };
    use norn_api::authz::{AccessRequest, Authorizer, ReadRequest};
    use norn_api::host::DevHost;
    use norn_api::object_routes::get_queried_object;
    use norn_api::refusal::Refusal;
    use norn_cell::engine::NativeEngine;
    use norn_ir::ArtifactEnvelope;
    use norn_kernel::{
        ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
        LogicalTime,
    };
    use serde_json::{Value, json};

    use super::super::query_support::governed::GovernedCommit as _;
    use super::{Floor, demo_scope};

    const SCOPE: &str = "org_demo/dev";

    struct TreasuryAuthz;
    impl Authorizer for TreasuryAuthz {
        fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn read(&self, _: &ReadRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn action(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            Ok(())
        }
        fn action_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
            Ok(())
        }
        fn action_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
            Ok(())
        }
        fn reveal(&self, actor: &str, marking: &str) -> bool {
            actor == "auditor" && marking == "treasury.balance"
        }
    }

    fn treasury_rules(bal_ty: &Value, amt_ty: &Value, slice: &Value) -> (Value, Value) {
        let bin = |id: &str, fun: &str, out: Value, rty: Value, swap: bool| {
            let (lhs, rhs) = if swap { (1, 0) } else { (0, 1) };
            json!({"ruleId": id, "ruleVersion": "3", "params": {"amount": amt_ty}, "output": out,
                "slice": slice, "program": {"params": [{"name": "amount", "ty": amt_ty}],
                "body": {"lets": [
                    {"id": 0, "ty": bal_ty, "op": {"kind": "read", "path": {"alias": "vault", "property": "balance"}}},
                    {"id": 1, "ty": amt_ty, "op": {"kind": "param", "param": 0}},
                    {"id": 2, "ty": rty, "op": {"kind": "bin", "fun": fun, "lhs": lhs, "rhs": rhs}}
                ], "result": 2}}})
        };
        let sub_rule = bin(
            "treasury.disburse.write.vault.balance",
            "sub",
            bal_ty.clone(),
            json!({"kind": "int", "lo": -1000, "hi": 1000}),
            false,
        );
        let guard_rule = bin(
            "treasury.disburse.refuse.0",
            "gt",
            json!({"kind": "bool"}),
            json!({"kind": "bool"}),
            true,
        );
        (sub_rule, guard_rule)
    }

    fn treasury_docs(implicit_range: bool) -> Vec<Value> {
        let ext = "norn.v2/1.0.0";
        let (bal_ty, amt_ty) = (
            json!({"kind": "int", "lo": 0, "hi": 1000}),
            json!({"kind": "int", "lo": 1, "hi": 1000}),
        );
        let slice =
            json!([{"key": "triggerObject", "name": "vault", "objectType": "treasury.Vault"}]);
        let (sub_rule, guard_rule) = treasury_rules(&bal_ty, &amt_ty, &slice);
        let (pre, ref_codes) = if implicit_range {
            (json!([]), json!([]))
        } else {
            (
                json!([{"refusal": "treasury.insufficient_funds", "rule": guard_rule, "payload": {}}]),
                json!(["treasury.insufficient_funds"]),
            )
        };
        let meta = |kind: &str, name: &str, payload: Value| {
            json!({"irVersion": "0.1", "artifactId": format!("treasury.{name}.{kind}"), "kind": kind,
                "namespace": "treasury", "name": name, "version": "1.0.0", "lifecycle": "draft",
                "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": [],
                "provenance": {"source": "authoring_sdk"}, "payload": payload})
        };
        vec![
            meta(
                "entity",
                "markings",
                json!({"entityVersion": "2.0", "markings": [
                    {"id": "treasury.balance", "label": "Balance", "severity": "high", "category": "treasury", "mask": {"kind": "null"}}
                ]}),
            ),
            meta(
                "entity",
                "Vault",
                json!({"entityVersion": "2.0",
                "objectType": {"name": "treasury.Vault", "implements": ["finance.CashContainer"], "properties": [
                    {"id": "label", "type": {"kind": "text"}},
                    {"id": "balance", "type": {"kind": "integer"}, "markings": ["treasury.balance"]}
                ]},
                "extensions": {ext: {"object": {"name": "treasury.Vault", "implements": ["finance.CashContainer"],
                    "scope": ["org", "environment"], "version": "1.0.0", "properties": {
                        "label": {"type": {"kind": "text", "maxBytes": 32}},
                        "balance": {"type": bal_ty, "markings": ["treasury.balance"]}
                    }}}}}),
            ),
            meta(
                "action",
                "disburse",
                json!({"actionId": "treasury.disburse", "scopeRequired": ["orgId", "environmentId"],
                "idempotent": false, "ledgered": true,
                "writes": [{"entityKind": "treasury.Vault", "change": "modified"}],
                "inputSchema": {"type": "object", "properties": {
                    "ids": {"type": "object", "properties": {"vault": {"type": "string"}}, "required": ["vault"], "additionalProperties": false},
                    "input": {"type": "object", "properties": {"amount": {"type": "integer"}}, "required": ["amount"], "additionalProperties": false}
                }, "required": ["ids", "input"], "additionalProperties": false},
                "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
                "access": {"artifactId": "treasury.policy.policy", "version": "1.0.0"},
                "extensions": {ext: {
                    "action": {
                        "contract": {"actionId": "treasury.disburse", "actionVersion": "2", "bindings": [{"name": "vault", "objectType": "treasury.Vault", "mode": "pin"}]},
                        "inputSchema": {"amount": amt_ty}, "slice": slice,
                        "writes": [{"binding": "vault", "objectType": "treasury.Vault", "property": "balance", "rule": sub_rule}],
                        "preconditions": pre, "refusals": ref_codes,
                        "access": "treasury.policy", "scope": ["org", "environment"],
                        "confidentialOutcome": ["treasury.balance"]
                    },
                    "refusals": if implicit_range { json!([]) } else { json!([{"code": "treasury.insufficient_funds", "category": "precondition"}]) }
                }}}),
            ),
            meta(
                "policy",
                "policy",
                json!({"accessVersion": "0.1", "policyId": "treasury.policy",
                    "rules": [
                        {"ruleId": "disburse", "actions": ["treasury.disburse"], "resourceType": "treasury.Vault",
                            "scope": {"dimensions": ["org", "environment"]}, "allOf": [{"role": {"anyOf": ["operator", "auditor"]}}]},
                        {"ruleId": "read_Vault", "actions": ["norn.read"], "resourceType": "treasury.Vault",
                            "scope": {"dimensions": ["org", "environment"]}, "allOf": [{"role": {"anyOf": ["operator", "auditor"]}}]},
                        {"ruleId": "reveal_auditor", "actions": ["norn.reveal"], "resourceType": "norn.Marking",
                            "scope": {"dimensions": ["org", "environment"]},
                            "allOf": [{"role": {"anyOf": ["auditor"]}}, {"marking": {"anyOf": ["treasury.balance"]}}]}
                    ],
                    "extensions": {ext: {"declared": true,
                        "domain": {"namespace": "treasury", "access": "treasury.policy", "scope": ["org", "environment"], "version": "1.0.0"},
                        "access": {"policyId": "treasury.policy",
                        "roles": ["operator", "auditor"], "reveal": {"auditor": ["treasury.balance"]}, "version": "1.0.0"}}}}),
            ),
            json!({"irVersion": "0.1", "artifactId": "finance.CashContainer.entity", "kind": "entity",
                "namespace": "finance", "name": "CashContainer", "version": "0.1.0", "lifecycle": "draft",
                "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": [],
                "provenance": {"source": "authoring_sdk"},
                "payload": {"entityVersion": "2.0", "interface": {"name": "finance.CashContainer"},
                    "extensions": {ext: {"synthesizedStub": true}}}}),
        ]
    }

    fn host_with_balance(balance: i64, implicit_range: bool) -> DevHost<NativeEngine> {
        let docs = treasury_docs(implicit_range);
        let artifacts: Vec<ArtifactEnvelope> =
            serde_json::from_value(docs.clone().into()).expect("artifacts");
        let mut store = super::super::action_cell::admitted_store(&docs, |model| {
            norn_api::action_admission::prepare_action_model_for(model, &artifacts)
        });
        let row = super::super::cell_fixture::put_row(
            "treasury.Vault",
            "v1",
            [("label", "main".into()), ("balance", balance.into())],
        );
        store
            .commit(&super::super::cell_fixture::writes(
                SCOPE.into(),
                2,
                vec![row],
            ))
            .expect("seed");
        super::super::cell_fixture::dev_host(store, demo_scope(), TreasuryAuthz).expect("host")
    }

    fn disburse(
        host: &DevHost<NativeEngine>,
        actor: &str,
        key: &str,
        amount: i64,
    ) -> Result<ActionReceipt, Refusal> {
        let query = ActionQuery {
            org_id: Some("org_demo".into()),
            environment_id: Some("dev".into()),
            version: None,
        };
        let req = ActionRequest {
            input: serde_json::from_value(
                json!({"ids": {"vault": "v1"}, "input": {"amount": amount}}),
            )
            .expect("input"),
            idempotency_key: key.to_owned(),
            trace: None,
        };
        match call_action(
            host,
            &query,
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

    fn read_vault(host: &DevHost<NativeEngine>, actor: &str) -> Value {
        let scope = super::super::cell_fixture::demo_query();
        let doc = get_queried_object(
            host,
            &scope,
            Some(actor),
            "treasury.Vault",
            "v1",
            &super::super::hosted_read::Mapping,
        )
        .expect("vault read");
        serde_json::to_value(doc).expect("json")
    }

    #[hegel::test(crate::hegel_cases(8))]
    fn uncleared_caller_sees_identical_opaque_outcome_while_cleared_principals_observe_exact_state(
        tc: hegel::TestCase,
    ) {
        let implicit_range = tc.draw(hegel::generators::booleans());
        let amt = tc.draw(crate::ints::<i64>(20, 400));
        let hi_bal = amt.saturating_add(tc.draw(crate::ints::<i64>(10, 500)));
        let lo_bal = tc.draw(crate::ints::<i64>(0, amt.saturating_sub(1)));
        let want_code = if implicit_range {
            "core.out_of_range"
        } else {
            "treasury.insufficient_funds"
        };
        let commit_host = host_with_balance(hi_bal, implicit_range);
        let refuse_host = host_with_balance(lo_bal, implicit_range);
        let c1 = disburse(&commit_host, "operator", "k1", amt).expect("commit opaque");
        let r1 = disburse(&refuse_host, "operator", "k1", amt).expect("refuse opaque");
        assert_eq!(
            (
                c1.outcome,
                c1.version,
                c1.receipt.commit_seq,
                c1.receipt.recorded_at_ms
            ),
            (ActionCallOutcome::Accepted, 0, 0, 0)
        );
        let (c1_json, r1_json) = (
            serde_json::to_string(&c1).unwrap(),
            serde_json::to_string(&r1).unwrap(),
        );
        assert_eq!(c1_json, r1_json);
        let c_rep = disburse(&commit_host, "operator", "k1", amt).expect("commit replay");
        let r_rep = disburse(&refuse_host, "operator", "k1", amt).expect("refuse replay");
        assert_eq!(serde_json::to_string(&c_rep).unwrap(), c1_json);
        assert_eq!(serde_json::to_string(&r_rep).unwrap(), r1_json);
        let c_conf = disburse(&commit_host, "operator", "k1", amt.saturating_add(1)).unwrap_err();
        let r_conf = disburse(&refuse_host, "operator", "k1", amt.saturating_add(1)).unwrap_err();
        assert_eq!(
            (c_conf.status, c_conf.code.as_str()),
            (r_conf.status, r_conf.code.as_str())
        );
        assert_eq!(
            read_vault(&commit_host, "operator"),
            read_vault(&refuse_host, "operator")
        );
        assert_eq!(
            read_vault(&commit_host, "auditor")["values"]["balance"],
            json!(hi_bal.saturating_sub(amt))
        );
        assert_eq!(
            read_vault(&refuse_host, "auditor")["values"]["balance"],
            json!(lo_bal)
        );
        let aud_ok = disburse(&commit_host, "auditor", "k2", 10).expect("auditor commit");
        assert_eq!(aud_ok.outcome, ActionCallOutcome::Committed);
        assert!(aud_ok.version > 0 && aud_ok.receipt.commit_seq > 0);
        let aud_err = disburse(&refuse_host, "auditor", "k2", amt).unwrap_err();
        assert_eq!((aud_err.status, aud_err.code.as_str()), (422, want_code));
    }
}
