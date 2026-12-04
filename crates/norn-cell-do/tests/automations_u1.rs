//! AUTOMATION-1 (Unit 1): author-grant authority (`AUTH-ATTENUATE-1`),
//! transactional trigger outbox (`AUTOMATION-OUTBOX-1`), and reserved
//! automation idempotency key namespace (`AUTOMATION-KEY-1`) end to end
//! through the hosted fetch dispatch.

mod cases {
    use std::error::Error;
    use std::path::Path;

    use crate::hosted::{NOW, PROD_SCOPE as TENANT_QUERY, bearer, file_tenant, prod_scope};
    use norn_api::automation_definitions::{
        automation_approved_key, automation_run_key, automation_triggers_for_commit,
        pending_automation_continuation_count, pending_automation_trigger_count,
        pending_automation_triggers,
    };
    use norn_api::provision::PROVISION_PATH;
    use norn_api::refusal::Refusal;
    use norn_cell::StoreOptions;
    use norn_cell::engine::{NativeEngine, SqlEngine};
    use norn_cell::retained::RetainedLifecycle;
    use norn_cell_do::base;
    use norn_cell_do::principal::TokenPrincipals;
    use norn_cell_do::server::Response;
    use norn_cell_do::tenant::Tenant;
    use norn_ir::RuntimeValue;
    use serde_json::{Value, json};

    use super::super::action_steps::step_cell::{
        APPROVER, Cell, FLOW_ID, MELT, MELT_ACTION, OPERATOR, SCOPE, call, call_with, cell,
        cell_on, cell_with_definition_blind_approver, melt_body,
    };

    type TestResult<T = ()> = Result<T, Box<dyn Error>>;

    const POLICY: &str = "constitution.melt.access.policy";
    const HANDLE_KEY: [u8; 32] = [7; 32];

    fn checked<T>(result: Result<T, Refusal>) -> Result<T, String> {
        result.map_err(|refusal| format!("{refusal:?}"))
    }

    fn user_token(role: &str) -> String {
        bearer(
            "user",
            "org_a",
            role,
            &format!("user-{role}-of-org_a"),
            false,
        )
    }

    fn melt_artifacts_with_policy(roles: &[&str]) -> TestResult<Vec<Value>> {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../norn-cell/tests/fixtures/constitution.json"
        ))?;
        let access = json!({ "artifactId": POLICY, "version": "1.0.0" });
        let mut artifacts = fixture
            .get("withLoss")
            .and_then(Value::as_array)
            .ok_or("missing withLoss artifacts")?
            .clone();
        for artifact in &mut artifacts {
            let fields = artifact.as_object_mut().ok_or("invalid fixture artifact")?;
            fields.insert(
                "scope".into(),
                json!({ "orgId": "org_a", "environmentId": "prod" }),
            );
            if fields.get("kind").and_then(Value::as_str) == Some("action") {
                fields
                    .get_mut("payload")
                    .and_then(Value::as_object_mut)
                    .ok_or("missing action payload")?
                    .insert("access".into(), access.clone());
            }
        }
        artifacts.push(json!({
            "artifactId": POLICY,
            "dependencies": [],
            "irVersion": "0.1",
            "kind": "policy",
            "lifecycle": "active",
            "name": "Melt access",
            "namespace": "constitution",
            "payload": {
                "accessVersion": "0.1",
                "policyId": "constitution.melt.access",
                "rules": [{
                    "ruleId": "callers",
                    "actions": [MELT_ACTION],
                    "resourceType": MELT,
                    "scope": { "dimensions": ["org", "environment"] },
                    "allOf": [{ "role": { "anyOf": roles } }]
                }]
            },
            "provenance": { "source": "authoring_sdk", "sourcePath": "tests/automations_u1.rs" },
            "scope": { "orgId": "org_a", "environmentId": "prod" },
            "version": "1.0.0"
        }));
        Ok(artifacts)
    }

    struct TenantCell {
        tenant: Tenant<NativeEngine>,
        tokens: TokenPrincipals,
    }

    impl TenantCell {
        fn call(&mut self, method: &str, path: &str, auth: Option<&str>, body: &str) -> Response {
            self.tenant.handle(
                &self.tokens,
                &crate::hosted::request(method, path, TENANT_QUERY, auth, NOW, body),
            )
        }

        fn install_as_owner(&mut self, mut def: Value) -> TestResult {
            let admit = self.call(
                "POST",
                "/v1/definitions:admit",
                Some(&user_token("owner")),
                &def.to_string(),
            );
            assert_eq!(admit.status, 200, "{}", admit.body);
            let admitted = serde_json::from_str::<Value>(&admit.body)?;
            add_signoff(&mut def, &admitted)?;
            let installed = self.call(
                "POST",
                "/v1/definitions:install",
                Some(&user_token("owner")),
                &def.to_string(),
            );
            assert_eq!(installed.status, 200, "{}", installed.body);
            Ok(())
        }
    }

    fn provisioned_tenant(path: &Path, roles: &[&str]) -> TestResult<TenantCell> {
        provisioned_tenant_with_artifacts(path, &melt_artifacts_with_policy(roles)?)
    }

    fn provisioned_tenant_with_artifacts(
        path: &Path,
        artifacts: &[Value],
    ) -> TestResult<TenantCell> {
        let (tenant, tokens) = file_tenant(path, &prod_scope(), Some(&HANDLE_KEY))?;
        let mut cell = TenantCell { tenant, tokens };
        let body = json!({
            "baseSha256": base::trusted_base()?.sha256(),
            "artifacts": artifacts,
        })
        .to_string();
        let response = cell.call("POST", PROVISION_PATH, Some(&user_token("owner")), &body);
        assert_eq!(response.status, 200, "{}", response.body);
        Ok(cell)
    }

    fn automation_payload(title: &str, when: &Value) -> Value {
        json!({
            "title": title,
            "enabled": true,
            "objectType": MELT,
            "when": when,
            "then": {
                "actionId": MELT_ACTION,
                "mode": "auto",
                "input": { "input_fine_g": "12", "output_fine_g": "10" }
            }
        })
    }

    fn add_signoff(body: &mut Value, admitted: &Value) -> TestResult {
        let digest = admitted
            .get("restatementSha256")
            .and_then(Value::as_str)
            .ok_or("missing admission restatement digest")?;
        body.as_object_mut()
            .ok_or("invalid definition request")?
            .insert("signoff".into(), json!({ "restatementSha256": digest }));
        Ok(())
    }

    fn install_automation<E: SqlEngine>(cell: &Cell<E>, id: &str, payload: &Value) -> TestResult {
        let mut body = json!({ "kind": "automation", "id": id, "payload": payload });
        let (status, admitted) = call(
            cell,
            "POST",
            "/v1/definitions:admit",
            OPERATOR,
            &body.to_string(),
        );
        assert_eq!(status, 200, "{admitted}");
        assert_eq!(
            admitted.get("admitted").and_then(Value::as_bool),
            Some(true),
            "{admitted}"
        );
        add_signoff(&mut body, &admitted)?;
        let (status, installed) = call(
            cell,
            "POST",
            "/v1/definitions:install",
            OPERATOR,
            &body.to_string(),
        );
        assert_eq!(status, 200, "{installed}");
        assert_eq!(
            installed.get("installed").and_then(Value::as_bool),
            Some(true),
            "{installed}"
        );
        Ok(())
    }

    fn install_approval<E: SqlEngine>(cell: &Cell<E>) -> TestResult {
        let mut body = json!({
            "kind": "approval",
            "id": "ops.melt_approval",
            "payload": {
                "action": MELT_ACTION,
                "decider": { "roles": ["admin"] },
                "question": "Approve melt conversion?",
                "risk": "high"
            }
        });
        let (status, admitted) = call(
            cell,
            "POST",
            "/v1/definitions:admit",
            OPERATOR,
            &body.to_string(),
        );
        assert_eq!(status, 200, "{admitted}");
        add_signoff(&mut body, &admitted)?;
        let (status, installed) = call(
            cell,
            "POST",
            "/v1/definitions:install",
            OPERATOR,
            &body.to_string(),
        );
        assert_eq!(status, 200, "{installed}");
        Ok(())
    }

    #[test]
    fn only_automation_installs_record_authority_in_the_ledger() -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("install-audit.sqlite");
        let automation_id = "ops.audit_melt";
        {
            let engine = NativeEngine::open(&path, StoreOptions::default())?;
            let cell = cell_on(engine, true);
            install_automation(
                &cell,
                automation_id,
                &automation_payload(
                    "Audit melt",
                    &json!({ "kind": "event", "event": "created" }),
                ),
            )?;
        }

        let engine = NativeEngine::open(&path, StoreOptions::default())?;
        let install_event = |id: &str| -> TestResult<Value> {
            let event: String = engine.query_row(
                "SELECT event FROM _norn_ledger
                     WHERE json_extract(event, '$.type') = 'definitions.installed'
                       AND json_extract(event, '$.diff.retained.id') = ?1",
                &[id.into()],
                |row| row.get(0),
            )?;
            Ok(serde_json::from_str(&event)?)
        };
        let flow = install_event(FLOW_ID)?;
        assert!(
            !flow["diff"]["retained"]
                .as_object()
                .ok_or("missing retained audit object")?
                .contains_key("authority")
        );
        let automation = install_event(automation_id)?;
        let authority = &automation["diff"]["retained"]["authority"];
        assert!(authority.is_object(), "{automation}");
        assert_eq!(authority["actionId"], MELT_ACTION);
        Ok(())
    }

    /// 1. Trigger recorded in the same commit as the write, and replay dedupes.
    #[test]
    fn trigger_recorded_in_same_commit_and_replay_dedupes() -> TestResult {
        let cell = cell();
        install_automation(
            &cell,
            "ops.on_melt_created",
            &automation_payload(
                "On melt created",
                &json!({ "kind": "event", "event": "created" }),
            ),
        )?;
        install_automation(
            &cell,
            "ops.on_melt_action",
            &automation_payload(
                "On melt convert action",
                &json!({ "kind": "event", "event": "action", "actionId": MELT_ACTION }),
            ),
        )?;
        install_automation(
            &cell,
            "ops.on_melt_updated",
            &automation_payload(
                "On melt updated",
                &json!({ "kind": "event", "event": "updated" }),
            ),
        )?;

        let body = melt_body("melt-1", "12", "10", "k-direct-1");
        let (status, committed) = call(
            &cell,
            "POST",
            &format!("/v1/actions/{MELT_ACTION}"),
            OPERATOR,
            &body,
        );
        assert_eq!(status, 200, "{committed}");
        assert_eq!(committed["outcome"], json!("committed"), "{committed}");
        let commit_seq = committed["receipt"]["commitSeq"]
            .as_u64()
            .ok_or("missing commit sequence")?;

        let recorded = checked(automation_triggers_for_commit(&cell.host, commit_seq))?;
        assert_eq!(recorded.len(), 2, "{recorded:?}");
        assert_eq!(recorded[0].key.automation_id, "ops.on_melt_action");
        assert_eq!(recorded[1].key.automation_id, "ops.on_melt_created");
        for candidate in &recorded {
            assert_eq!(candidate.key.revision, 1);
            assert_eq!(candidate.key.trigger_commit_seq, commit_seq);
            assert_eq!(candidate.key.object_type, MELT);
            assert_eq!(candidate.key.object_id, "melt-1");
            assert_eq!(candidate.key.object_version, 1);
            assert_eq!(candidate.action_id.as_deref(), Some(MELT_ACTION));
            assert_eq!(candidate.before_values, None);
            let after = candidate
                .after_values
                .as_ref()
                .ok_or("missing after values")?;
            assert_eq!(
                after.get("loss_fine_g"),
                Some(&RuntimeValue::from_json_text("2")?)
            );
        }

        // Exact retry replays the original receipt and adds no duplicate candidate.
        let (status, replayed) = call(
            &cell,
            "POST",
            &format!("/v1/actions/{MELT_ACTION}"),
            OPERATOR,
            &body,
        );
        assert_eq!(status, 200, "{replayed}");
        assert_eq!(replayed["outcome"], json!("replayed"), "{replayed}");
        assert_eq!(replayed["receipt"], committed["receipt"], "{replayed}");
        assert_eq!(
            checked(pending_automation_trigger_count(&cell.host))?,
            2,
            "replay must not record duplicate candidates"
        );
        Ok(())
    }

    /// 2. Crash or reopen after commit loses no candidate, and a refused/aborted
    ///    write records none.
    #[test]
    fn committed_candidate_survives_reopen_and_aborted_write_records_none() -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("automations-u1.sqlite");

        let commit_seq = {
            let engine = NativeEngine::open(&path, StoreOptions::default())?;
            let cell = cell_on(engine, true);
            install_automation(
                &cell,
                "ops.durable_watch",
                &automation_payload(
                    "Durable watch",
                    &json!({ "kind": "event", "event": "created" }),
                ),
            )?;

            // A call that violates the action precondition aborts before commit and records 0 candidates.
            let (bad_status, bad_body) = call(
                &cell,
                "POST",
                &format!("/v1/actions/{MELT_ACTION}"),
                OPERATOR,
                &melt_body("melt-bad", "10", "12", "k-bad-1"),
            );
            assert_ne!(bad_status, 200, "{bad_body}");
            assert_eq!(checked(pending_automation_trigger_count(&cell.host))?, 0);

            // A committed write records its candidate inside the same SQLite transaction.
            let (ok_status, committed) = call(
                &cell,
                "POST",
                &format!("/v1/actions/{MELT_ACTION}"),
                OPERATOR,
                &melt_body("melt-ok", "20", "17", "k-ok-1"),
            );
            assert_eq!(ok_status, 200, "{committed}");
            committed["receipt"]["commitSeq"]
                .as_u64()
                .ok_or("missing commit sequence")?
        };

        // Reopen the SQLite database from disk as a fresh process after a crash.
        let reopened_engine = NativeEngine::open(&path, StoreOptions::default())?;
        let reopened = cell_on(reopened_engine, false);
        let pending = checked(pending_automation_triggers(&reopened.host, 16))?;
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert_eq!(pending[0].key.automation_id, "ops.durable_watch");
        assert_eq!(pending[0].key.trigger_commit_seq, commit_seq);
        assert_eq!(pending[0].key.object_id, "melt-ok");
        assert_eq!(pending[0].key.object_version, 1);
        assert_eq!(pending[0].action_id.as_deref(), Some(MELT_ACTION));
        Ok(())
    }

    /// 3. Bound flow call records trigger candidates in the committing write.
    #[test]
    fn bound_flow_action_step_records_trigger_candidates() -> TestResult {
        let cell = cell();
        install_automation(
            &cell,
            "ops.flow_watch_created",
            &automation_payload(
                "Watch flow created",
                &json!({ "kind": "event", "event": "created" }),
            ),
        )?;
        install_automation(
            &cell,
            "ops.flow_watch_action",
            &automation_payload(
                "Watch flow action",
                &json!({ "kind": "event", "event": "action", "actionId": MELT_ACTION }),
            ),
        )?;

        let (status, opened) = call(
            &cell,
            "POST",
            "/v1/runs",
            OPERATOR,
            &json!({ "flow": FLOW_ID, "runId": "flow-auto-1" }).to_string(),
        );
        assert_eq!(status, 201, "{opened}");
        assert_eq!(checked(pending_automation_trigger_count(&cell.host))?, 0);

        let pending_query = format!("{SCOPE}&state=pending");
        let (_, page) = call_with(&cell, "GET", "/v1/decisions", &pending_query, APPROVER, "");
        let decision_id = page["items"][0]["id"]
            .as_str()
            .ok_or("missing response string")?
            .to_owned();
        let (status, decided) = call(
            &cell,
            "POST",
            &format!("/v1/decisions/{decision_id}:decide"),
            APPROVER,
            &json!({ "choice": "approve", "idempotencyKey": "k-flow-approve" }).to_string(),
        );
        assert_eq!(status, 200, "{decided}");
        assert_eq!(decided["run"]["state"], json!("completed"), "{decided}");

        let candidates = checked(pending_automation_triggers(&cell.host, 16))?;
        assert_eq!(candidates.len(), 2, "{candidates:?}");
        assert_eq!(candidates[0].key.automation_id, "ops.flow_watch_action");
        assert_eq!(candidates[1].key.automation_id, "ops.flow_watch_created");
        assert_eq!(
            candidates[0].key.trigger_commit_seq,
            candidates[1].key.trigger_commit_seq
        );
        for candidate in &candidates {
            assert_eq!(candidate.key.object_type, MELT);
            assert_eq!(candidate.key.object_id, "melt-7");
            assert_eq!(candidate.key.object_version, 1);
            assert_eq!(candidate.action_id.as_deref(), Some(MELT_ACTION));
        }
        Ok(())
    }

    /// 4. Approved proposal parks with 0 candidates and records its candidate
    ///    atomically when the approved call commits.
    #[test]
    fn approved_proposal_records_trigger_candidate_only_on_commit() -> TestResult {
        let cell = cell();
        install_approval(&cell)?;
        install_automation(
            &cell,
            "ops.approval_watch",
            &automation_payload(
                "Watch approved",
                &json!({ "kind": "event", "event": "created" }),
            ),
        )?;

        let body = melt_body("melt-7", "12", "10", "k-approved-1");
        let (status, parked) = call(
            &cell,
            "POST",
            &format!("/v1/actions/{MELT_ACTION}"),
            OPERATOR,
            &body,
        );
        assert_eq!(status, 202, "{parked}");
        assert_eq!(checked(pending_automation_trigger_count(&cell.host))?, 0);

        let decision_id = parked["decision"]["id"]
            .as_str()
            .ok_or("missing response string")?
            .to_owned();
        let (status, decided) = call(
            &cell,
            "POST",
            &format!("/v1/decisions/{decision_id}:decide"),
            APPROVER,
            &json!({ "choice": "approve", "idempotencyKey": "k-decide-1" }).to_string(),
        );
        assert_eq!(status, 200, "{decided}");
        assert_eq!(decided["call"]["state"], json!("not_executed"), "{decided}");
        assert_eq!(
            checked(pending_automation_trigger_count(&cell.host))?,
            0,
            "approving before commit must not record a candidate"
        );

        let (status, committed) = call(
            &cell,
            "POST",
            &format!("/v1/actions/{MELT_ACTION}"),
            OPERATOR,
            &body,
        );
        assert_eq!(status, 200, "{committed}");
        assert_eq!(committed["outcome"], json!("committed"), "{committed}");
        let commit_seq = committed["receipt"]["commitSeq"]
            .as_u64()
            .ok_or("missing commit sequence")?;

        let candidates = checked(automation_triggers_for_commit(&cell.host, commit_seq))?;
        assert_eq!(candidates.len(), 1, "{candidates:?}");
        assert_eq!(candidates[0].key.automation_id, "ops.approval_watch");
        assert_eq!(candidates[0].key.object_id, "melt-7");
        assert_eq!(candidates[0].key.object_version, 1);
        assert_eq!(candidates[0].action_id.as_deref(), Some(MELT_ACTION));
        Ok(())
    }

    #[test]
    fn automation_authorship_requires_the_installers_own_action_grant() -> TestResult {
        let dir = tempfile::tempdir()?;
        let def = json!({
            "kind": "automation", "id": "ops.owner_auto",
            "payload": automation_payload("Owner automation", &json!({ "kind": "event", "event": "created" })),
        });
        let mut owner_only = provisioned_tenant(&dir.path().join("owner.sqlite"), &["owner"])?;
        let mut member_only = provisioned_tenant(&dir.path().join("member.sqlite"), &["member"])?;
        for (cell, granted) in [(&mut owner_only, true), (&mut member_only, false)] {
            for role in ["owner", "admin"] {
                let response = cell.call(
                    "POST",
                    "/v1/definitions:admit",
                    Some(&user_token(role)),
                    &def.to_string(),
                );
                let expected = if granted && role == "owner" { 200 } else { 403 };
                assert_eq!(response.status, expected, "{role}: {}", response.body);
            }
        }
        let admitted = owner_only.call(
            "POST",
            "/v1/definitions:admit",
            Some(&user_token("owner")),
            &def.to_string(),
        );
        assert_eq!(admitted.status, 200, "{}", admitted.body);
        let admitted = crate::hosted::json_of(&admitted);
        assert_eq!(admitted["admitted"], true, "{admitted}");
        let mut signed = def.clone();
        add_signoff(&mut signed, &admitted)?;
        for (role, payload, status) in [
            ("admin", &signed, 403),
            ("owner", &def, 422),
            ("owner", &signed, 200),
        ] {
            let response = owner_only.call(
                "POST",
                "/v1/definitions:install",
                Some(&user_token(role)),
                &payload.to_string(),
            );
            assert_eq!(response.status, status, "{role}: {}", response.body);
        }

        let host = owner_only
            .tenant
            .serving_host()
            .ok_or("tenant has no serving host")?;
        let stored = checked(host.retained_definition("ops.owner_auto"))?
            .ok_or("missing retained automation")?;
        let authority = stored
            .definition
            .authority
            .ok_or("missing server-bound authority")?;
        assert_eq!(authority.author.subject, "user:user-owner-of-org_a");
        assert_eq!(authority.action_id, MELT_ACTION);
        assert_eq!(authority.object_type, MELT);
        assert!(authority.revocable);
        assert!(!authority.delegation_id.is_empty() && !authority.action_digest.is_empty());
        assert!(
            matches!(authority.parent_grant_ids.as_slice(), [grant]
            if grant.contains(POLICY) && grant.contains("callers")),
            "{:?}",
            authority.parent_grant_ids
        );
        Ok(())
    }

    /// 6b. Trigger actor's grant is never bound onto the automation; bound
    /// authority stays on the installing author, and retiring revokes it.
    #[test]
    fn trigger_actors_grant_is_never_used_and_retire_revokes_authority() -> TestResult {
        let dir = tempfile::tempdir()?;
        let mut shared =
            provisioned_tenant(&dir.path().join("shared.sqlite"), &["owner", "member"])?;
        let def = json!({
            "kind": "automation",
            "id": "ops.no_borrowing",
            "payload": automation_payload(
                "No borrowing",
                &json!({ "kind": "event", "event": "created" }),
            ),
        });
        shared.install_as_owner(def)?;

        let trigger_write = shared.call(
            "POST",
            &format!("/v1/actions/{MELT_ACTION}"),
            Some(&user_token("member")),
            &melt_body("melt-by-member", "15", "12", "k-member-1"),
        );
        assert_eq!(trigger_write.status, 200, "{}", trigger_write.body);
        let trigger_commit_seq =
            serde_json::from_str::<Value>(&trigger_write.body)?["receipt"]["commitSeq"]
                .as_u64()
                .ok_or("missing commit sequence")?;

        let host = shared
            .tenant
            .serving_host()
            .ok_or("tenant has no serving host")?;
        let stored = checked(host.retained_definition("ops.no_borrowing"))?
            .ok_or("missing retained automation")?;
        assert_eq!(
            stored
                .definition
                .authority
                .as_ref()
                .map(|a| a.author.subject.as_str()),
            Some("user:user-owner-of-org_a"),
            "authority must stay bound to installing author, never trigger actor"
        );
        assert_eq!(checked(pending_automation_trigger_count(host))?, 1);

        let retired = shared.call(
            "POST",
            "/v1/definitions/ops.no_borrowing:retire",
            Some(&user_token("owner")),
            &json!({ "expectedVersion": 1 }).to_string(),
        );
        assert_eq!(retired.status, 200, "{}", retired.body);
        let retired_seq = serde_json::from_str::<Value>(&retired.body)?
            .pointer("/receipt/commitSeq")
            .and_then(Value::as_u64)
            .ok_or("missing retirement commit sequence")?;
        let host = shared
            .tenant
            .serving_host()
            .ok_or("tenant has no serving host")?;
        let after_retire = checked(host.retained_definition("ops.no_borrowing"))?
            .ok_or("missing retained automation")?;
        assert_eq!(
            after_retire.definition.lifecycle,
            RetainedLifecycle::Retired
        );
        assert_eq!(after_retire.definition.authority, None);
        assert_eq!(
            checked(pending_automation_trigger_count(host))?,
            0,
            "retiring an automation must void its pending outbox candidates in the same transaction"
        );
        let audited = checked(automation_triggers_for_commit(host, trigger_commit_seq))?;
        assert_eq!(audited.len(), 1, "{audited:?}");
        assert_eq!(audited[0].voided_commit_seq, Some(retired_seq));

        let second_write = shared.call(
            "POST",
            &format!("/v1/actions/{MELT_ACTION}"),
            Some(&user_token("member")),
            &melt_body("melt-after-retire", "15", "12", "k-member-2"),
        );
        assert_eq!(second_write.status, 200, "{}", second_write.body);
        assert_eq!(
            checked(pending_automation_trigger_count(
                shared
                    .tenant
                    .serving_host()
                    .ok_or("tenant has no serving host")?
            ))?,
            0,
            "retired automation must neither keep pending candidates nor record new ones"
        );
        Ok(())
    }

    /// 6c. Conditional policy rules (requiring a resource/context predicate the
    /// admission-time PDP check cannot establish) fail closed: there is no
    /// role-conjunct fallback outside Cedar.
    #[test]
    fn conditional_grant_is_refused_at_admission_without_role_fallback() -> TestResult {
        let dir = tempfile::tempdir()?;
        let mut artifacts = melt_artifacts_with_policy(&["owner"])?;
        let policy = artifacts
            .iter_mut()
            .find(|artifact| artifact["kind"] == "policy")
            .ok_or("missing fixture policy")?;
        policy["payload"]["rules"][0]["allOf"]
            .as_array_mut()
            .ok_or("missing rule conditions")?
            .push(json!({ "resource": { "name": "id", "op": "eq", "value": "m" } }));
        let mut cell =
            provisioned_tenant_with_artifacts(&dir.path().join("conditional.sqlite"), &artifacts)?;
        let body = json!({
            "kind": "automation",
            "id": "ops.conditional_denied",
            "payload": automation_payload(
                "Conditional denied",
                &json!({ "kind": "event", "event": "created" }),
            ),
        });
        let refused = cell.call(
            "POST",
            "/v1/definitions:admit",
            Some(&user_token("owner")),
            &body.to_string(),
        );
        assert_eq!(
            refused.status, 403,
            "conditional rule must not bypass Cedar via role fallback: {}",
            refused.body
        );
        Ok(())
    }

    const SPECIAL_MELT: &str = "constitution.SpecialMelt";

    fn special_melt_artifact() -> Value {
        json!({
            "artifactId": "constitution.SpecialMelt.entity",
            "dependencies": [
                {
                    "artifactId": "constitution.Melt.entity",
                    "kind": "entity",
                    "required": true,
                    "version": "1.0.0"
                }
            ],
            "irVersion": "0.1",
            "kind": "entity",
            "lifecycle": "draft",
            "name": "Special fine-metal conversion",
            "namespace": "constitution",
            "payload": {
                "entityVersion": "2.0",
                "objectType": {
                    "name": SPECIAL_MELT,
                    "extends": MELT,
                    "properties": []
                }
            },
            "provenance": { "source": "authoring_sdk", "sourcePath": "tests/automations_u1.rs" },
            "scope": { "orgId": "org_a", "environmentId": "prod" },
            "version": "1.0.0"
        })
    }

    /// 6d. Watching a supertype requires an explicit Cedar grant across every
    /// subtype the automation rule can match; granting only the supertype
    /// refuses, while granting supertype and subtype binds both parent grant ids.
    #[test]
    fn supertype_automation_requires_author_grant_on_every_subtype() -> TestResult {
        let dir = tempfile::tempdir()?;
        let special_entity = special_melt_artifact();
        let mut parent_only_artifacts = melt_artifacts_with_policy(&["owner"])?;
        parent_only_artifacts.push(special_entity.clone());
        let mut parent_only = provisioned_tenant_with_artifacts(
            &dir.path().join("parent-only.sqlite"),
            &parent_only_artifacts,
        )?;
        let watch_parent = json!({
            "kind": "automation",
            "id": "ops.watch_parent",
            "payload": automation_payload(
                "Watch parent",
                &json!({ "kind": "event", "event": "created" }),
            ),
        });
        let refused_parent = parent_only.call(
            "POST",
            "/v1/definitions:admit",
            Some(&user_token("owner")),
            &watch_parent.to_string(),
        );
        assert_eq!(
            refused_parent.status, 403,
            "missing subtype grant must refuse supertype automation: {}",
            refused_parent.body
        );

        let mut both_artifacts = melt_artifacts_with_policy(&["owner"])?;
        both_artifacts.push(special_entity);
        let policy = both_artifacts
            .iter_mut()
            .find(|artifact| artifact["kind"] == "policy")
            .ok_or("missing fixture policy")?;
        policy["payload"]["rules"] = json!([
            {
                "ruleId": "melt_parent",
                "actions": [MELT_ACTION],
                "resourceType": MELT,
                "scope": { "dimensions": ["org", "environment"] },
                "allOf": [{ "role": { "anyOf": ["owner"] } }]
            },
            {
                "ruleId": "melt_special",
                "actions": [MELT_ACTION],
                "resourceType": SPECIAL_MELT,
                "scope": { "dimensions": ["org", "environment"] },
                "allOf": [{ "role": { "anyOf": ["owner"] } }]
            }
        ]);
        let mut both =
            provisioned_tenant_with_artifacts(&dir.path().join("both.sqlite"), &both_artifacts)?;
        both.install_as_owner(watch_parent)?;
        let host = both
            .tenant
            .serving_host()
            .ok_or("tenant has no serving host")?;
        let stored = checked(host.retained_definition("ops.watch_parent"))?
            .ok_or("missing retained automation")?;
        let authority = stored
            .definition
            .authority
            .ok_or("missing bound authority")?;
        assert_eq!(
            authority.parent_grant_ids.len(),
            2,
            "{:?}",
            authority.parent_grant_ids
        );
        assert!(
            authority
                .parent_grant_ids
                .iter()
                .any(|id| id.contains("melt_parent")),
            "{:?}",
            authority.parent_grant_ids
        );
        assert!(
            authority
                .parent_grant_ids
                .iter()
                .any(|id| id.contains("melt_special")),
            "{:?}",
            authority.parent_grant_ids
        );
        Ok(())
    }

    /// 7. Public action route unconditionally refuses automation-namespace
    ///    idempotency keys, both ungated and under an active approval gate.
    #[test]
    fn public_route_refuses_automation_namespace_idempotency_keys() -> TestResult {
        let cell = cell();
        install_automation(
            &cell,
            "ops.key_watch",
            &automation_payload("Key watch", &json!({ "kind": "event", "event": "created" })),
        )?;

        assert_reserved_action_keys_refused(&cell)?;
        install_approval(&cell)?;
        assert_reserved_action_keys_refused(&cell)?;
        Ok(())
    }

    fn assert_reserved_action_keys_refused(cell: &Cell) -> TestResult {
        let run_key = checked(automation_run_key("ops.key_watch", 1, 5, MELT, "melt-1", 1))?;
        let approved_key = checked(automation_approved_key("dec_1"))?;
        for reserved in [
            "norn.automation.run.deadbeef",
            "norn.automation/custom",
            run_key.as_str(),
            approved_key.as_str(),
        ] {
            let (status, refusal) = call(
                cell,
                "POST",
                &format!("/v1/actions/{MELT_ACTION}"),
                OPERATOR,
                &melt_body("melt-reserved", "12", "10", reserved),
            );
            assert_eq!(status, 400, "{reserved}: {refusal}");
            assert_eq!(
                refusal.get("code").and_then(Value::as_str),
                Some("request.invalid"),
                "{refusal}"
            );
            assert_eq!(
                refusal
                    .pointer("/diagnostics/0/span/pointer")
                    .and_then(Value::as_str),
                Some("/idempotencyKey"),
                "{refusal}"
            );
        }

        // Nothing committed, nothing parked, and zero candidates or continuations recorded.
        let (get_status, _) = call(
            cell,
            "GET",
            &format!("/v1/objects/{MELT}/melt-reserved"),
            OPERATOR,
            "",
        );
        assert_eq!(get_status, 404);
        let pending_query = format!("{SCOPE}&state=pending");
        let (_, page) = call_with(cell, "GET", "/v1/decisions", &pending_query, APPROVER, "");
        assert_eq!(page.get("total").and_then(Value::as_u64), Some(0), "{page}");
        assert_eq!(checked(pending_automation_trigger_count(&cell.host))?, 0);
        assert_eq!(
            checked(pending_automation_continuation_count(&cell.host))?,
            0
        );
        Ok(())
    }

    /// 8. Hidden automations never alter or refuse business writes and never
    ///    leak their existence in ordinary action responses or refusals.
    #[test]
    fn hidden_automations_are_never_disclosed_in_business_write_responses_or_refusals() -> TestResult
    {
        let cell = cell_with_definition_blind_approver();
        let baseline = cell_with_definition_blind_approver();
        let id = "ops.hidden_watch";
        install_automation(
            &cell,
            id,
            &automation_payload(
                "Hidden watch",
                &json!({ "kind": "event", "event": "created" }),
            ),
        )?;

        let (denied, _) = call(&cell, "GET", &format!("/v1/definitions/{id}"), APPROVER, "");
        assert_eq!(denied, 403);
        let path = format!("/v1/actions/{MELT_ACTION}");
        let success_body = melt_body("melt-approver-ok", "15", "12", "k-approver-ok");
        for host in [&cell, &baseline] {
            let (status, response) = call(host, "POST", &path, APPROVER, &success_body);
            assert_eq!(status, 200, "{response}");
            assert!(
                !response
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("automation")
            );
        }

        let invalid_body = melt_body("melt-approver-bad", "10", "15", "k-approver-bad");
        let (status, refused) = call(&cell, "POST", &path, APPROVER, &invalid_body);
        let (baseline_status, baseline_refused) =
            call(&baseline, "POST", &path, APPROVER, &invalid_body);
        assert_eq!(status, 422, "{refused}");
        assert_eq!(
            refused["code"],
            json!("action.precondition_failed"),
            "{refused}"
        );
        assert_eq!(status, baseline_status, "{baseline_refused}");
        assert_eq!(refused["code"], baseline_refused["code"]);
        assert!(
            !refused
                .to_string()
                .to_ascii_lowercase()
                .contains("automation")
        );
        assert_eq!(checked(pending_automation_trigger_count(&cell.host))?, 1);
        assert_eq!(
            checked(pending_automation_continuation_count(&cell.host))?,
            0
        );
        Ok(())
    }
}
