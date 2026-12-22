use norn_cell::engine::SqlEngine;
use norn_checker::policy_targets::codes::BUILT_IN_TARGET;
use serde_json::value::RawValue;

use super::{CellRuntime, encode_apply_body};
use crate::cell_definitions::already_installed;
use crate::kernel_set;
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

    pub fn ignored_read_rules(&self) -> Result<Vec<String>, Refusal> {
        let Some(active) = self.host.active_definitions()? else {
            return Ok(Vec::new());
        };
        let retained =
            kernel_set::retained_artifacts(&active.canonical_set).map_err(Refusal::host)?;
        Ok(norn_checker::built_in_read_targets(&retained)
            .into_iter()
            .map(|finding| {
                format!(
                    "{}: {}",
                    finding.artifact_id.as_deref().unwrap_or_default(),
                    finding.message
                )
            })
            .collect())
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::{BUILT_IN_TARGET, CellRuntime};
    use crate::object_query::ObjectQueryParams;
    use crate::runtime::LocalCellPacks;
    use crate::scope::CellScope;
    use norn_cell::InstalledDefinitionInput;
    use norn_ir::RuntimeValue;
    use serde_json::{Value, json, value::RawValue};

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
        assert!(
            runtime
                .ignored_read_rules()
                .map_err(|refusal| refusal.explanation)?
                .is_empty()
        );
        let active = runtime
            .host
            .active_definitions()
            .map_err(|refusal| refusal.explanation)?
            .ok_or("no definitions")?;
        let canonical = RuntimeValue::from_json_text(&json!(pack("1.0.0", &bad)).to_string())
            .map_err(|error| error.to_string())?
            .canonical_json()
            .map_err(|error| error.to_string())?;
        runtime
            .host
            .install_definitions_with(
                None,
                InstalledDefinitionInput {
                    canonical_set: String::from_utf8(canonical)?,
                    registry: Vec::new(),
                    receipt_sha256: active.receipt_sha256.clone(),
                    admission_receipt: active.admission_receipt.clone(),
                    readmission: None,
                    diff: json!({}),
                    installed_at: active.installed_at.saturating_add(1),
                    layout: None,
                },
                Some(active.version),
                |_| Ok(()),
                &[],
            )
            .map_err(|refusal| refusal.explanation)?;
        drop(runtime);

        for startup in [Vec::new(), pack("1.0.0", &bad)] {
            let runtime = open(&startup)?.map_err(|refusal| refusal.explanation)?;
            let ignored = runtime
                .ignored_read_rules()
                .map_err(|refusal| refusal.explanation)?;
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
        }

        let refused = open(&pack("1.0.1", &bad))?.err().ok_or("installed again")?;
        assert!(
            refused
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == BUILT_IN_TARGET)
        );
        Ok(())
    }
}
