use norn_cell::engine::SqlEngine;
use norn_checker::policy_targets::codes::BUILT_IN_TARGET;
use serde_json::value::RawValue;

use super::{CellRuntime, encode_apply_body};
use crate::cell_definitions::already_installed;
use crate::refusal::Refusal;

fn names_only_built_in_types(refusal: &Refusal) -> bool {
    let mut errors = refusal
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == "error")
        .peekable();
    errors.peek().is_some() && errors.all(|diagnostic| diagnostic.code == BUILT_IN_TARGET)
}

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn apply_startup_pack(self, artifacts: &[Box<RawValue>]) -> Result<Self, Refusal> {
        if !artifacts.is_empty() {
            let expected = self.active_definitions_version()?.unwrap_or(1);
            let body = encode_apply_body(artifacts, expected);
            let (owner, scope) = self.startup_owner();
            if let Err(refusal) = self.apply_definitions(&scope, Some(&owner), &body)
                && !(names_only_built_in_types(&refusal) && already_installed(&self.host, &body)?)
            {
                return Err(refusal);
            }
        }
        Ok(self)
    }

    #[must_use]
    pub fn ignored_read_rules(&self) -> Vec<String> {
        self.policy.ignored_reads()
    }

    #[must_use]
    pub fn access_refusals(&self, unverified_callers: bool) -> Vec<String> {
        self.policy.refusals(unverified_callers)
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::{BUILT_IN_TARGET, CellRuntime};
    use crate::authz::Authorizer;
    use crate::object_query::ObjectQueryParams;
    use crate::policy::{LocalActor, with_actor};
    use crate::runtime::LocalCellPacks;
    use crate::scope::CellScope;
    use norn_cell::InstalledDefinitionInput;
    use norn_checker::{
        DiagnosticsDigest, EntityArtifactSetContext, ReceiptSources,
        check_artifact_set_with_receipt,
    };
    use norn_ir::{ActionRoot, ResourceLimitProfile, RuntimeValue};
    use norn_kernel::{ActionDenial, ActionReadTypeAuthzRequest};
    use serde_json::{Value, json, value::RawValue};
    use std::collections::{BTreeMap, BTreeSet};

    type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn artifact(id: &str, kind: &str, version: &str, payload: &Value) -> Value {
        json!({
            "irVersion": "0.1", "artifactId": id, "kind": kind, "name": "Item", "namespace": "demo",
            "scope": {"orgId": "org_demo", "environmentId": "dev"}, "version": version,
            "lifecycle": "draft", "provenance": {"source": "authoring_sdk"}, "dependencies": [],
            "payload": payload,
        })
    }

    fn rule(id: &str, resource: &str) -> Value {
        json!({
            "ruleId": id, "actions": ["norn.read"], "resourceType": resource,
            "scope": {"dimensions": ["org", "environment"]},
            "allOf": [{"role": {"anyOf": ["owner"]}}],
        })
    }

    fn pack(version: &str, rules: &[Value]) -> Vec<Value> {
        vec![
            artifact(
                "demo.Item.entity",
                "entity",
                version,
                &json!({"entityVersion": "2.0", "objectType": {
                    "name": "demo.Item", "properties": [{"id": "label", "type": {"kind": "text"}}],
                }}),
            ),
            artifact(
                "demo.desk.policy",
                "policy",
                "1.0.0",
                &json!({"accessVersion": "0.1", "policyId": "demo.desk", "rules": rules}),
            ),
        ]
    }

    fn raw(artifacts: &[Value]) -> Test<Vec<Box<RawValue>>> {
        artifacts
            .iter()
            .map(|artifact| Ok(serde_json::value::to_raw_value(artifact)?))
            .collect()
    }

    fn said<T>(outcome: Result<T, super::Refusal>) -> Test<T> {
        outcome.map_err(|refusal| refusal.explanation.into())
    }

    fn stored_as_admitted(artifacts: &[Value]) -> Test<InstalledDefinitionInput> {
        let values = artifacts
            .iter()
            .map(|artifact| RuntimeValue::from_json_text(artifact.to_string()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        let checked = check_artifact_set_with_receipt(
            &ReceiptSources::new(&values, &[]).map_err(|error| error.to_string())?,
            &EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base: &[],
                tenant: None,
            },
            &ResourceLimitProfile::norn_limits_v1(),
        )
        .map_err(|error| error.to_string())?;
        assert!(
            checked.receipt.admitted
                || checked
                    .diagnostics
                    .iter()
                    .all(|finding| finding.code == BUILT_IN_TARGET)
        );
        let mut receipt = checked.receipt;
        receipt.admitted = true;
        receipt.diagnostics = DiagnosticsDigest::of(&[]).map_err(|error| error.to_string())?;
        let canonical_set = RuntimeValue::Array(values)
            .canonical_json()
            .map_err(|error| error.to_string())?;
        Ok(InstalledDefinitionInput {
            canonical_set: String::from_utf8(canonical_set)?,
            registry: Vec::new(),
            receipt_sha256: receipt
                .content_sha256()
                .map_err(|error| error.to_string())?,
            admission_receipt: Some(String::from_utf8(
                receipt
                    .canonical_json()
                    .map_err(|error| error.to_string())?,
            )?),
            readmission: None,
            diff: json!({}),
            installed_at: 1_001,
            layout: None,
        })
    }

    #[test]
    fn an_installed_rule_on_a_built_in_type_is_ignored_and_reported_but_never_reinstalled() -> Test
    {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("cell.db");
        let open = |artifacts: &[Value]| -> Test<Result<CellRuntime<_>, super::Refusal>> {
            let app_artifacts = raw(artifacts)?;
            let packs = LocalCellPacks {
                app_artifacts: &app_artifacts,
                ..LocalCellPacks::default()
            };
            let scope = CellScope {
                org_id: "org_demo".into(),
                environment_id: "dev".into(),
            };
            Ok(CellRuntime::open_file(&path, scope, 1_000, &packs))
        };
        let good = [rule("item", "demo.Item")];
        let bad = [rule("item", "demo.Item"), rule("calls", "norn.ActionCall")];

        let runtime = open(&pack("1.0.0", &good))?.map_err(|refusal| refusal.explanation)?;
        assert_eq!(runtime.ignored_read_rules(), [""; 0]);
        let active = runtime
            .host
            .active_definitions()
            .map_err(|refusal| refusal.explanation)?
            .ok_or("no definitions")?;
        runtime
            .host
            .install_definitions_with(
                None,
                stored_as_admitted(&pack("1.0.0", &bad))?,
                Some(active.version),
                |_| Ok(()),
                &[],
            )
            .map_err(|refusal| refusal.explanation)?;
        drop(runtime);

        let action: ActionRoot = serde_json::from_value(json!({
            "actionId": "demo.touch", "scopeRequired": ["orgId", "environmentId"],
            "idempotent": true, "ledgered": true, "inputSchema": {}, "outputSchema": {},
        }))?;
        for startup in [Vec::new(), pack("1.0.0", &bad)] {
            let runtime = open(&startup)?.map_err(|refusal| refusal.explanation)?;
            let ignored = runtime.ignored_read_rules();
            assert_eq!(ignored.len(), 1);
            assert!(ignored.iter().all(|line| line.contains("norn.ActionCall")));
            let (owner, scope) = runtime.startup_owner();
            let query = ObjectQueryParams::default();
            let read = |object_type| {
                runtime
                    .query_objects(&scope, Some(&owner), object_type, &query)
                    .err()
                    .map(|refusal| refusal.status)
            };
            assert_eq!(read("norn.ActionCall"), Some(403));
            assert_eq!(read("demo.Item"), None);

            let within = BTreeMap::from([
                ("orgId".to_owned(), "org_demo".to_owned()),
                ("environmentId".to_owned(), "dev".to_owned()),
            ]);
            let slice = |object_type: &str| -> Test<Result<(), ActionDenial>> {
                let object_type = serde_json::from_value(json!(object_type))?;
                Ok(with_actor(Some(&owner), || {
                    runtime
                        .policy
                        .action_read_type(&ActionReadTypeAuthzRequest {
                            action: &action,
                            scope: &within,
                            actor: &owner.user_id,
                            input: &norn_ir::RuntimeObject::new(),
                            object_type: &object_type,
                        })
                }))
            };
            assert_eq!(slice("norn.ActionCall")?, Err(ActionDenial::Invisible));
            assert_eq!(slice("demo.Item")?, Ok(()));
        }

        let refused = open(&pack("1.0.1", &bad))?.err().ok_or("installed again")?;
        assert!(
            refused
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == BUILT_IN_TARGET)
        );

        for startup in [pack("1.0.0", &good), Vec::new()] {
            let repaired = open(&startup)?.map_err(|refusal| refusal.explanation)?;
            assert_eq!(repaired.ignored_read_rules(), [""; 0]);
        }
        Ok(())
    }

    #[test]
    fn corrected_definitions_install_while_conflicting_rules_refuse_everything() -> Test {
        let mut own = rule("own", "demo.Item");
        own.pointer_mut("/allOf")
            .and_then(Value::as_array_mut)
            .ok_or("no conditions")?
            .push(json!({"resource": {"name": "label", "op": "eq",
                "value": {"principalAttribute": norn_ir::access_scope::SUBJECT_OPERAND}}}));
        let good = pack("1.0.0", &[rule("item", "demo.Item")]);
        let bad = pack("1.0.0", &[rule("item", "demo.Item"), own.clone()]);
        let corrected = pack("1.0.0", &[own]);
        for reviewed in [false, true] {
            let directory = tempfile::tempdir()?;
            let path = directory.path().join("cell.db");
            let open = |pack: &[Value]| -> Test<Result<CellRuntime<_>, super::Refusal>> {
                let app_artifacts = raw(pack)?;
                let packs = LocalCellPacks {
                    app_artifacts: &app_artifacts,
                    ..LocalCellPacks::default()
                };
                let scope = CellScope {
                    org_id: "org_demo".into(),
                    environment_id: "dev".into(),
                };
                Ok(CellRuntime::open_file(&path, scope, 1_000, &packs))
            };
            let runtime = said(open(&good)?)?;
            assert_eq!(runtime.access_refusals(true), [""; 0]);
            let version = said(runtime.active_definitions_version())?.ok_or("no version")?;
            runtime
                .host
                .install_definitions_with(
                    None,
                    stored_as_admitted(&bad)?,
                    Some(version),
                    |_| Ok(()),
                    &[],
                )
                .map_err(|refusal| refusal.explanation)?;
            drop(runtime);
            let refused = open(&bad)?.err().ok_or("conflicting rules started")?;
            assert!(
                refused
                    .diagnostics
                    .iter()
                    .any(|finding| finding.message.contains("permits it on every record"))
            );

            let runtime = said(open(&[])?)?;
            assert!(
                matches!(&runtime.access_refusals(false)[..], [only] if only.contains("rule own of demo.desk"))
            );
            let (_, scope) = runtime.startup_owner();
            let owner = LocalActor::owner("casey").attested();
            let read = || {
                runtime
                    .query_objects(
                        &scope,
                        Some(&owner),
                        "demo.Item",
                        &ObjectQueryParams::default(),
                    )
                    .err()
                    .map(|refusal| refusal.status)
            };
            assert_eq!(read(), Some(403));

            let version = said(runtime.active_definitions_version())?.ok_or("no version")?;
            let mut body = json!({"artifacts": corrected, "expectedVersion": version});
            if reviewed {
                body["impactContext"] = json!("a".repeat(64));
                let plan = said(runtime.plan_definitions(&scope, Some(&owner), &body.to_string()))?;
                body["expectedSnapshot"] = json!(plan.impact_snapshot.ok_or("no snapshot")?);
            }
            let member = LocalActor::new("dana", vec!["member".to_owned()]).attested();
            let body = body.to_string();
            assert_eq!(
                runtime
                    .apply_definitions(&scope, Some(&member), &body)
                    .err()
                    .map(|refusal| refusal.status),
                Some(403)
            );
            said(runtime.apply_definitions(&scope, Some(&owner), &body))?;
            assert_eq!(runtime.access_refusals(false), [""; 0]);
            assert_eq!(runtime.access_refusals(true).len(), 1);
            assert_eq!(read(), None);
        }
        Ok(())
    }

    #[test]
    fn only_a_declared_role_audits_and_admin_alone_does_not() -> Test {
        let mut audit = rule("audit", "norn.Activity");
        *audit.pointer_mut("/actions").ok_or("no actions")? = json!(["norn.audit"]);
        *audit.pointer_mut("/allOf").ok_or("no conditions")? =
            json!([{"role": {"anyOf": ["records_auditor"]}}]);
        let app_artifacts = raw(&pack("1.0.0", &[rule("item", "demo.Item"), audit]))?;
        let packs = LocalCellPacks {
            app_artifacts: &app_artifacts,
            ..LocalCellPacks::default()
        };
        let directory = tempfile::tempdir()?;
        let scope = CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        };
        let runtime =
            CellRuntime::open_file(&directory.path().join("cell.db"), scope, 1_000, &packs)
                .map_err(|refusal| refusal.explanation)?;
        for (role, audits) in [
            ("records_auditor", true),
            ("admin", false),
            ("owner", false),
            ("viewer", false),
        ] {
            let caller = LocalActor::new("casey", vec![role.to_owned()]);
            let allowed = with_actor(Some(&caller), || runtime.policy.audits("casey"));
            assert_eq!(allowed, audits, "{role}");
            assert!(!with_actor(Some(&caller), || runtime
                .policy
                .audits("someone-else")));
        }
        Ok(())
    }
}
