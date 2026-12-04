use std::collections::BTreeMap;

use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::diff::{Snapshot, diff};
use super::{MAX_WORLDS_PER_SESSION, frontier, wire};
use crate::local_cell::ScenarioCell;
use crate::refusal::Refusal;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorldId(pub u64);

const ROOT: WorldId = WorldId(0);

/// Source adapters resolve confined files once, then replay pinned inputs.
pub trait ExploreRunner {
    fn boot(&self) -> Result<ScenarioCell, Refusal>;
    fn prepare(
        &self,
        step: &mut RuntimeValue,
    ) -> Result<Vec<Box<serde_json::value::RawValue>>, Refusal>;
    fn run(
        &self,
        cell: &ScenarioCell,
        step: &RuntimeValue,
        pack: &[Box<serde_json::value::RawValue>],
    ) -> Result<StepOutcome, Refusal>;
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepOutcome {
    pub value: RuntimeValue,
    pub refusal_code: Option<String>,
    pub explain_allow: Value,
}

impl StepOutcome {
    fn expectation(&self) -> Value {
        if let Some(code) = &self.refusal_code {
            json!({"ok":false,"refusalCode":code})
        } else {
            match self.value.get("outcome").and_then(RuntimeValue::as_str) {
                Some("pending") => json!({"ok":true,"pending":true}),
                Some("replayed") => json!({"ok":true,"replayed":true}),
                Some("committed") if self.value.get("receipt").is_some() => {
                    json!({"ok":true,"replayed":false})
                }
                _ => json!({"ok":true}),
            }
        }
    }
}

pub(super) struct Step {
    pub document: RuntimeValue,
    pack: Vec<Box<serde_json::value::RawValue>>,
}

pub(super) struct World {
    pub parent: Option<WorldId>,
    pub step: Option<Step>,
    pub outcome: Option<StepOutcome>,
    clock_ms: u64,
    state_diff: RuntimeValue,
}

/// The root and immutable descendants of a single scenario.
pub struct ExploreSession {
    pub(super) runner: Box<dyn ExploreRunner>,
    pub(super) worlds: BTreeMap<WorldId, World>,
    pub(super) tip: WorldId,
    fixture: Value,
    pub(super) principals: Vec<Value>,
}

impl ExploreSession {
    pub fn new(
        runner: Box<dyn ExploreRunner>,
        fixture: Value,
        principals: Vec<Value>,
    ) -> Result<Self, Refusal> {
        let clock_ms = runner.boot()?.clock_ms();
        let root = World {
            parent: None,
            step: None,
            outcome: None,
            clock_ms,
            state_diff: RuntimeValue::Null,
        };
        Ok(Self {
            runner,
            worlds: BTreeMap::from([(ROOT, root)]),
            tip: ROOT,
            fixture,
            principals,
        })
    }

    pub fn root_info(&self, session_id: u64) -> Result<Value, Refusal> {
        let root = self.snapshot(ROOT)?;
        let lineage = self.lineage(ROOT)?;
        Ok(json!({"sessionId":session_id,"rootWorldId":ROOT,
            "schema":frontier::schema(&root), "frontier":frontier::report(&root, &lineage),
            "redTeam":{"enabled":true,"rawDebug":"isolated committed state"}}))
    }

    pub(super) fn world(&self, id: WorldId) -> Result<&World, Refusal> {
        self.worlds
            .get(&id)
            .ok_or_else(|| Refusal::invalid("unknown exploration world"))
    }

    fn lineage(&self, id: WorldId) -> Result<Vec<&World>, Refusal> {
        let mut path = Vec::new();
        let mut current = self.world(id)?;
        path.push(current);
        while let Some(parent) = current.parent {
            current = self.world(parent)?;
            path.push(current);
        }
        path.reverse();
        Ok(path)
    }

    pub(super) fn history(&self, id: WorldId) -> Result<Vec<&Step>, Refusal> {
        let mut path = Vec::new();
        let mut current = self.world(id)?;
        while let (Some(step), Some(parent)) = (&current.step, current.parent) {
            path.push(step);
            current = self.world(parent)?;
        }
        path.reverse();
        Ok(path)
    }

    pub(super) fn replay(
        &self,
        steps: &[&Step],
    ) -> Result<(ScenarioCell, Option<StepOutcome>), Refusal> {
        let cell = self.runner.boot()?;
        let mut outcome = None;
        for step in steps {
            outcome = Some(self.runner.run(&cell, &step.document, &step.pack)?);
        }
        Ok((cell, outcome))
    }

    pub(super) fn snapshot(&self, id: WorldId) -> Result<Snapshot, Refusal> {
        self.replay(&self.history(id)?)?.0.explore_snapshot()
    }

    pub fn step(
        &mut self,
        parent: Option<WorldId>,
        mut document: RuntimeValue,
    ) -> Result<RuntimeValue, Refusal> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Response<'a> {
            world_id: WorldId,
            parent_world_id: WorldId,
            clock_ms: u64,
            outcome: Outcome<'a>,
            state_diff: &'a RuntimeValue,
            explain_allow: &'a Value,
            frontier_delta: Value,
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Outcome<'a> {
            value: &'a RuntimeValue,
            refusal_code: Option<&'a str>,
            allowed: bool,
        }
        let parent = parent.unwrap_or(self.tip);
        let id = self.append(parent, &mut document)?;
        let world = self.world(id)?;
        let outcome = world
            .outcome
            .as_ref()
            .ok_or_else(|| Refusal::invalid("missing exploration outcome"))?;
        wire(&Response {
            world_id: id,
            parent_world_id: parent,
            clock_ms: world.clock_ms,
            outcome: Outcome {
                value: &outcome.value,
                refusal_code: outcome.refusal_code.as_deref(),
                allowed: outcome.refusal_code.is_none(),
            },
            state_diff: &world.state_diff,
            explain_allow: &outcome.explain_allow,
            frontier_delta: frontier::observation(world),
        })
    }

    pub(super) fn append(
        &mut self,
        parent: WorldId,
        document: &mut RuntimeValue,
    ) -> Result<WorldId, Refusal> {
        if self.worlds.len() >= MAX_WORLDS_PER_SESSION {
            return Err(Refusal::invalid("exploration world limit exceeded"));
        }
        self.world(parent)?;
        let pack = self.runner.prepare(document)?;
        let (cell, _) = self.replay(&self.history(parent)?)?;
        let before = cell.explore_snapshot()?;
        let mut outcome = self.runner.run(&cell, document, &pack)?;
        let after = cell.explore_snapshot()?;
        if document.get("rawDebug").and_then(RuntimeValue::as_bool) == Some(true) {
            let kind = document.get("type").and_then(RuntimeValue::as_str);
            let id = document.get("id").and_then(RuntimeValue::as_str);
            let raw: Vec<_> = after
                .rows
                .iter()
                .filter_map(|((row_kind, row_id), row)| {
                    (kind
                        .is_some_and(|kind| super::frontier::includes_type(&after, row_kind, kind))
                        && id.is_none_or(|id| id == row_id))
                    .then_some(row)
                })
                .collect();
            outcome.value = wire(&BTreeMap::from([
                ("actorScoped", outcome.value),
                ("rawCommitted", wire(&raw)?),
            ]))?;
        }
        let state_diff = wire(&diff(&before, &after))?;
        let id = WorldId(self.tip.0.saturating_add(1));
        self.worlds.insert(
            id,
            World {
                parent: Some(parent),
                step: Some(Step {
                    document: document.clone(),
                    pack,
                }),
                outcome: Some(outcome),
                clock_ms: cell.clock_ms(),
                state_diff,
            },
        );
        self.tip = id;
        Ok(id)
    }

    pub fn inspect(
        &self,
        id: Option<WorldId>,
        view: &str,
        compare: Option<WorldId>,
    ) -> Result<RuntimeValue, Refusal> {
        let id = id.unwrap_or(self.tip);
        let world = self.world(id)?;
        match view {
            "schema" => wire(&frontier::schema(&self.snapshot(id)?)),
            "frontier" => wire(&frontier::report(&self.snapshot(id)?, &self.lineage(id)?)),
            "diff" => compare.map_or_else(
                || Ok(world.state_diff.clone()),
                |left| wire(&diff(&self.snapshot(left)?, &self.snapshot(id)?)),
            ),
            "explain_allow" => wire(&world.outcome.as_ref().map(|outcome| &outcome.explain_allow)),
            "export_test" => {
                let steps = self.history(id)?;
                let outcomes = self.path_outcomes(id)?;
                self.export(&steps, outcomes)
            }
            _ => Err(Refusal::invalid("unknown exploration view")),
        }
    }

    fn path_outcomes(&self, id: WorldId) -> Result<Vec<Value>, Refusal> {
        let mut codes = Vec::new();
        let mut current = self.world(id)?;
        while let (Some(outcome), Some(parent)) = (&current.outcome, current.parent) {
            codes.push(outcome.expectation());
            current = self.world(parent)?;
        }
        codes.reverse();
        Ok(codes)
    }

    pub(super) fn export(
        &self,
        steps: &[&Step],
        expectations: Vec<Value>,
    ) -> Result<RuntimeValue, Refusal> {
        let mut scenario = wire(&self.fixture)?;
        let root = scenario
            .as_object_mut()
            .ok_or_else(|| Refusal::invalid("invalid exploration fixture"))?;
        let mut documents = Vec::with_capacity(steps.len());
        for (step, expect) in steps.iter().zip(expectations) {
            let mut document = step.document.clone();
            let fields = document
                .as_object_mut()
                .ok_or_else(|| Refusal::invalid("invalid exploration step"))?;
            fields.remove("rawDebug");
            if fields.get("op").and_then(RuntimeValue::as_str) != Some("advance_clock") {
                fields.insert("expect".to_owned(), wire(&expect)?);
            }
            documents.push(document);
        }
        root.insert("steps".to_owned(), RuntimeValue::Array(documents));
        Ok(scenario)
    }

    pub(super) fn replay_expectations(&self, steps: &[&Step]) -> Result<Vec<Value>, Refusal> {
        let cell = self.runner.boot()?;
        steps
            .iter()
            .map(|step| {
                self.runner
                    .run(&cell, &step.document, &step.pack)
                    .map(|outcome| outcome.expectation())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use norn_ir::access::{
        AccessCondition, AccessIr, AccessRule, AccessScope, PolicyRoot, RoleCondition,
        ScopeDimension,
    };
    use norn_ir::{ObjectTypeName, RuntimeValue};
    use serde_json::{Value, json, value::RawValue};

    use super::{ExploreRunner, ExploreSession, ROOT, StepOutcome, WorldId};
    use crate::actions::{ActionAnswer, ActionQuery};
    use crate::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalActor, LocalCellPacks, ScenarioCell};
    use crate::refusal::Refusal;
    use crate::scope::CellScope;

    struct BillingRunner {
        artifacts: Vec<Box<RawValue>>,
    }

    impl BillingRunner {
        fn new() -> Self {
            let entity = json!({
                "artifactId": "billing.Invoice.entity", "dependencies": [], "irVersion": "0.1",
                "kind": "entity", "lifecycle": "draft", "name": "Invoice", "namespace": "billing",
                "payload": {
                    "entityVersion": "2.0",
                    "objectType": {
                        "identity": [{ "name": "primary", "properties": ["invoice_id"] }],
                        "name": "billing.Invoice",
                        "properties": [
                            { "id": "invoice_id", "type": { "kind": "text" } },
                            { "id": "amount", "type": { "kind": "integer" } }
                        ]
                    }
                },
                "provenance": { "source": "authoring_sdk", "sourcePath": "billing.ts" },
                "scope": { "orgId": "org_billing", "environmentId": "dev" }, "version": "0.1.0"
            });
            let action = json!({
                "artifactId": "billing.invoice.approve.action", "dependencies": [], "irVersion": "0.1",
                "kind": "action", "lifecycle": "draft", "name": "Approve invoice", "namespace": "billing",
                "payload": {
                    "access": { "artifactId": "billing.invoice.access.policy", "version": "0.1.0" },
                    "actionId": "billing.invoice.approve",
                    "effectProgram": {
                        "entityArtifactId": "billing.Invoice.entity",
                        "entityArtifactVersion": "0.1.0",
                        "kind": "upsert_input_object",
                        "objectIdField": "invoice_id",
                        "objectKind": "billing.Invoice"
                    },
                    "idempotent": true,
                    "inputSchema": {
                        "additionalProperties": false,
                        "properties": { "invoice_id": { "type": "string" }, "amount": { "type": "integer" } },
                        "required": ["invoice_id", "amount"], "type": "object"
                    },
                    "ledgered": true,
                    "outputSchema": {
                        "additionalProperties": false,
                        "properties": { "invoice_id": { "type": "string" } },
                        "required": ["invoice_id"], "type": "object"
                    },
                    "preconditions": ["input.amount > 0"],
                    "scopeRequired": ["orgId", "environmentId"], "title": "Approve invoice",
                    "writes": [
                        { "change": "created", "entityKind": "billing.Invoice" },
                        { "change": "modified", "entityKind": "billing.Invoice" }
                    ]
                },
                "provenance": { "source": "authoring_sdk", "sourcePath": "billing.ts" },
                "scope": { "orgId": "org_billing", "environmentId": "dev" }, "version": "0.1.0"
            });
            let policy = json!({
                "artifactId": "billing.invoice.access.policy", "dependencies": [], "irVersion": "0.1",
                "kind": "policy", "lifecycle": "draft", "name": "Invoice access", "namespace": "billing",
                "payload": PolicyRoot::Access(AccessIr::with_rules("billing.invoice.access", vec![
                    AccessRule {
                        rule_id: "allow_approver".to_owned(),
                        actions: vec!["billing.invoice.approve".to_owned()],
                        resource_type: ObjectTypeName("billing.Invoice".to_owned()),
                        scope: AccessScope { dimensions: vec![ScopeDimension::Org, ScopeDimension::Environment] },
                        all_of: vec![AccessCondition::Role(RoleCondition { any_of: vec!["approver".to_owned()] })],
                    }
                ])),
                "provenance": { "source": "authoring_sdk", "sourcePath": "billing.ts" },
                "scope": { "orgId": "org_billing", "environmentId": "dev" }, "version": "0.1.0"
            });
            let artifacts = [entity, action, policy]
                .into_iter()
                .map(|val| RawValue::from_string(val.to_string()).unwrap())
                .collect();
            Self { artifacts }
        }
    }

    impl ExploreRunner for BillingRunner {
        fn boot(&self) -> Result<ScenarioCell, Refusal> {
            ScenarioCell::open_in_memory(
                CellScope {
                    org_id: "org_billing".to_owned(),
                    environment_id: "dev".to_owned(),
                },
                DEFAULT_LOCAL_CLOCK_MS,
                &LocalCellPacks {
                    base_artifacts: &[],
                    app_artifacts: &self.artifacts,
                },
            )
        }

        fn prepare(&self, _step: &mut RuntimeValue) -> Result<Vec<Box<RawValue>>, Refusal> {
            Ok(Vec::new())
        }

        fn run(
            &self,
            cell: &ScenarioCell,
            step: &RuntimeValue,
            _pack: &[Box<RawValue>],
        ) -> Result<StepOutcome, Refusal> {
            let action_id = step.get("actionId").and_then(RuntimeValue::as_str).unwrap();
            let user_id = step
                .pointer("/actor/userId")
                .and_then(RuntimeValue::as_str)
                .unwrap();
            let roles: Vec<String> = step
                .pointer("/actor/roles")
                .and_then(RuntimeValue::as_array)
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect();
            let actor = LocalActor::new(user_id, roles);
            let body = serde_json::json!({
                "input": step.get("input").unwrap(),
                "idempotencyKey": step.get("idempotencyKey").unwrap(),
            })
            .to_string();
            let query = ActionQuery {
                org_id: Some("org_billing".to_owned()),
                environment_id: Some("dev".to_owned()),
                version: None,
            };
            let (result, mut explain_allow) = cell.explore_trace(|cell| {
                match cell.call_action(&query, Some(&actor), action_id, &body)? {
                    ActionAnswer::Receipt(receipt) => {
                        norn_ir::runtime::encode(&receipt).map_err(Refusal::host)
                    }
                    ActionAnswer::Pending(pending) => {
                        norn_ir::runtime::encode(&pending).map_err(Refusal::host)
                    }
                }
            });
            let (value, refusal_code) = match result {
                Ok(val) => (val, None),
                Err(refusal) => (
                    norn_ir::runtime::encode(&refusal).map_err(Refusal::host)?,
                    Some(refusal.code),
                ),
            };
            if let Some(obj) = explain_allow.as_object_mut() {
                obj.insert("operation".to_owned(), json!("action"));
                obj.insert("actionId".to_owned(), json!(action_id));
            }
            Ok(StepOutcome {
                value,
                refusal_code,
                explain_allow,
            })
        }
    }

    fn step_doc(user: &str, role: &str, key: &str, amount: i64) -> RuntimeValue {
        RuntimeValue::from_json_text(
            json!({
                "op": "action",
                "actionId": "billing.invoice.approve",
                "idempotencyKey": key,
                "actor": { "userId": user, "roles": [role] },
                "input": { "invoice_id": "inv-1", "amount": amount }
            })
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn refusal_traces_populate_authorization_and_forking_preserves_parent_frontier() {
        let mut session = ExploreSession::new(
            Box::new(BillingRunner::new()),
            json!({ "name": "billing", "org": "org_billing", "env": "dev", "steps": [] }),
            Vec::new(),
        )
        .unwrap();
        let root_frontier = session.inspect(Some(ROOT), "frontier", None).unwrap();

        // 1) Authz refusal populates `authorization` with RuleDenied + Denied.
        let denied = session
            .step(Some(ROOT), step_doc("auditor", "viewer", "k-deny", 50))
            .unwrap();
        assert_eq!(
            denied.pointer("/outcome/allowed"),
            Some(&RuntimeValue::Bool(false))
        );
        let authz = denied
            .pointer("/explainAllow/authorization")
            .and_then(RuntimeValue::as_array)
            .unwrap();
        assert!(
            !authz.is_empty(),
            "authz refusal must record evaluated authorization"
        );
        assert!(authz.iter().any(|entry| {
            entry.get("kind").and_then(RuntimeValue::as_str) == Some("ruleDenied")
                && entry.get("ruleId").and_then(RuntimeValue::as_str) == Some("allow_approver")
        }));
        assert!(authz.iter().any(|entry| {
            entry.get("kind").and_then(RuntimeValue::as_str) == Some("denied")
                && entry.get("principal").and_then(RuntimeValue::as_str) == Some("auditor")
        }));

        let parent_frontier = session.inspect(Some(WorldId(1)), "frontier", None).unwrap();
        assert_eq!(
            session.inspect(Some(ROOT), "frontier", None).unwrap(),
            root_frontier
        );

        // 2) Forking from parent world(1) with a precondition refusal keeps parent frontier immutable
        //    and records the matched authorization rule on the precondition refusal trace.
        let precond = session
            .step(Some(WorldId(1)), step_doc("alice", "approver", "k-pre", 0))
            .unwrap();
        assert_eq!(
            precond.pointer("/outcome/allowed"),
            Some(&RuntimeValue::Bool(false))
        );
        let pre_authz = precond
            .pointer("/explainAllow/authorization")
            .and_then(RuntimeValue::as_array)
            .unwrap();
        assert!(pre_authz.iter().any(|entry| {
            entry.get("kind").and_then(RuntimeValue::as_str) == Some("matched")
                && entry.get("ruleId").and_then(RuntimeValue::as_str) == Some("allow_approver")
        }));

        // 3) Forking from parent world(1) with an admitted step MUST NOT mutate root or parent frontier.
        let admitted = session
            .step(Some(WorldId(1)), step_doc("alice", "approver", "k-ok", 50))
            .unwrap();
        assert_eq!(
            admitted.pointer("/outcome/allowed"),
            Some(&RuntimeValue::Bool(true))
        );
        assert_eq!(
            session.inspect(Some(ROOT), "frontier", None).unwrap(),
            root_frontier
        );
        assert_eq!(
            session.inspect(Some(WorldId(1)), "frontier", None).unwrap(),
            parent_frontier
        );
        let child_frontier: Value =
            serde_json::to_value(session.inspect(Some(WorldId(3)), "frontier", None).unwrap())
                .unwrap();
        assert_eq!(
            child_frontier.get("writtenTypesWithoutLaws"),
            Some(&json!(["billing.Invoice"]))
        );
        assert_eq!(
            serde_json::to_value(&parent_frontier)
                .unwrap()
                .get("writtenTypesWithoutLaws"),
            Some(&json!([]))
        );
    }
}
