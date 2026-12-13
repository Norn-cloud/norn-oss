#![cfg(not(target_arch = "wasm32"))]

use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, read_denied};
use norn_api::question_routes::{QuestionRuntime, QuestionSnapshot};
use norn_api::{refusal::Refusal, scope::CellScope};
use norn_cell::engine::SqlEngine;
use norn_cell::flow_run::RunStarter;
use norn_cell::{HostStore, ObjectRecord};
use norn_checker::metric::compute::QuestionPlan;
use norn_kernel::ActionReadTypeAuthzRequest as ReadType;
use norn_kernel::{ActionAuthzRequest as Act, ActionDenial, ActionReadAuthzRequest as Read};

pub(super) fn demo_scope() -> CellScope {
    CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    }
}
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
    use norn_cell::{CommitBatch, FactWriteRow, HostStore, MAIN_WORLD};
    use norn_ir::ArtifactEnvelope;
    use serde_json::{Value, json};

    use super::super::query_support::governed::GovernedCommit as _;
    use super::{demo_scope, refused};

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
            let mut writes = vec![];
            for (key, dept, salary) in people {
                let values = serde_json::from_value(json!({"dept": dept, "salary": salary}))?;
                let (object_type, key) = ("hr.Employee".into(), key.into());
                writes.push(FactWriteRow::Put {
                    object_type,
                    key,
                    values,
                });
            }
            let (world, scope) = (MAIN_WORLD.into(), SCOPE.into());
            store.commit(&CommitBatch {
                world,
                scope,
                logical_time: 2,
                writes,
                ..CommitBatch::default()
            })?;
            let host =
                norn_api::host::DevHost::from_store(store, demo_scope(), |c| c.payload.clone())
                    .map_err(refused)?
                    .with_authorizer(grants);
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
