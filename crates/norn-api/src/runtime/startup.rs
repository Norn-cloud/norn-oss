use std::collections::{BTreeMap, BTreeSet};

use norn_cell::engine::SqlEngine;
use norn_checker::policy_targets::codes::WITHOUT_EFFECT;
use norn_checker::v2_ext::codes::{
    DEFINITION_UNREADABLE, INTERFACE_NOT_MET, LAW_NOT_APPLIED, MARKED_PARTS,
};
use serde_json::value::RawValue;

use super::{CellRuntime, encode_apply_body};
use crate::cell_definitions::{
    admit_installed, already_installed, base_findings, codes, types_with_unapplied_laws,
};
use crate::refusal::codes::LAST_KEEPER;
use crate::refusal::{Refusal, RefusalDiagnostic};

const STILL_STARTS: &str =
    ". The definitions already installed still work: start with their source, or without a source";

const A_KEEPER_FIRST: &str = ". To start with these definitions, first save a record that they name as a keeper, active and without an end date";

const KEEPS_RUNNING: &str = ". The installed definitions keep running, and what this names is hidden or refused until an admin or owner installs corrected definitions";

const UNREAD_KEEPS_RUNNING: &str = ". The installed definitions keep running until an admin or owner installs corrected definitions. A type or a field of a type whose marking can't be read stays hidden until then";

const LAW_KEEPS_RUNNING: &str = ". The installed definitions keep running. Until an admin or owner installs corrected definitions, no save applies this law, and actions on the records it is about can be refused";

const LAW_STAYS_IN_BASE: &str = ". The base this cell was created with holds this law, and an install doesn't replace it. No save applies it, and actions on the records it is about can be refused";

const STAYS_IN_BASE: &str = ". The base this cell was created with holds this definition, and an install doesn't replace it. What this names stays hidden or refused";

const UNREAD_STAYS_IN_BASE: &str = ". The base this cell was created with holds this definition, and an install doesn't replace it. A type or a field of a type whose marking can't be read stays hidden";

const SHAPE_KEEPS_RUNNING: &str = ". The installed definitions keep running. Until an admin or owner installs corrected definitions, don't rely on what this interface promises about the type";

const SHAPE_STAYS_IN_BASE: &str = ". The base this cell was created with holds this definition, and an install doesn't replace it. Don't rely on what this interface promises about the type";

type Endings = (&'static str, &'static str, &'static str, &'static str);

const KEPT: Endings = (
    KEEPS_RUNNING,
    UNREAD_KEEPS_RUNNING,
    LAW_KEEPS_RUNNING,
    SHAPE_KEEPS_RUNNING,
);

fn may_keep_running(refusal: &Refusal) -> bool {
    let mut errors = refusal
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == "error")
        .peekable();
    errors.peek().is_some()
        && errors.all(|diagnostic| {
            let code = diagnostic.code.as_str();
            WITHOUT_EFFECT.contains(&code)
                || INTERFACE_NOT_MET.contains(&code)
                || code == LAW_NOT_APPLIED
        })
}

impl<E: SqlEngine> CellRuntime<E> {
    pub(super) fn apply_startup_pack(
        mut self,
        artifacts: &[Box<RawValue>],
    ) -> Result<Self, Refusal> {
        if !artifacts.is_empty() {
            let expected = self.active_definitions_version()?.unwrap_or(1);
            let body = encode_apply_body(artifacts, expected);
            let (owner, scope) = self.startup_owner();
            let applied =
                crate::policy::at_startup(|| self.apply_definitions(&scope, Some(&owner), &body));
            let found = match applied {
                Ok(applied) => self.told(&applied.plan.diagnostics),
                Err(mut refusal) => {
                    if may_keep_running(&refusal) && already_installed(&self.host, &body)? {
                        self.told(&refusal.diagnostics)
                    } else {
                        if self.installed_set_starts() {
                            refusal.explanation.push_str(STILL_STARTS);
                            if refusal.code == LAST_KEEPER {
                                refusal.explanation.push_str(A_KEEPER_FIRST);
                            }
                        }
                        return Err(refusal);
                    }
                }
            };
            self.marked_parts = Some((self.active_definitions_version()?, found));
        }
        Ok(self)
    }

    fn marked_lines<'a>(
        &self,
        findings: impl Iterator<Item = (&'a str, &'a str)>,
        (marked, unread, law, shape): Endings,
    ) -> Vec<String> {
        let findings: Vec<_> = findings.collect();
        let affected = if findings
            .iter()
            .any(|(code, _)| *code == DEFINITION_UNREADABLE)
        {
            types_with_unapplied_laws(&self.host).unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        findings
            .into_iter()
            .filter(|(code, _)| {
                MARKED_PARTS.contains(code)
                    || INTERFACE_NOT_MET.contains(code)
                    || *code == LAW_NOT_APPLIED
            })
            .map(|(code, message)| {
                let then = if code == DEFINITION_UNREADABLE {
                    unread
                } else if code == LAW_NOT_APPLIED {
                    law
                } else if INTERFACE_NOT_MET.contains(&code) {
                    shape
                } else {
                    marked
                };
                let types = affected.get(message).filter(|types| !types.is_empty());
                let types = types.map_or_else(String::new, |types| {
                    format!(". Affected types: {}", types.join(", "))
                });
                format!("{message}{types}{then}")
            })
            .collect()
    }

    fn told(&self, diagnostics: &[RefusalDiagnostic]) -> Vec<String> {
        let changed = [
            codes::MARKING_ON_SAVED_RECORDS,
            codes::MARKING_ON_LINKED_RECORDS,
            codes::MARKING_ON_COPIED_VALUES,
            codes::MARKING_DROPPED,
            codes::ACCESS_CHANGED,
        ];
        let findings = diagnostics
            .iter()
            .map(|found| (found.code.as_str(), found.message.as_str()));
        let mut lines = self.marked_lines(findings, KEPT);
        lines.extend(
            diagnostics
                .iter()
                .filter(|finding| changed.contains(&finding.code.as_str()))
                .map(|finding| finding.message.clone()),
        );
        lines
    }

    fn installed_set_starts(&self) -> bool {
        match admit_installed(&self.host, &self.changes.whenever_free()) {
            Ok(installed) => installed.is_some(),
            Err(refusal) => may_keep_running(&refusal),
        }
    }

    #[must_use]
    pub fn ignored_rules(&self) -> Vec<String> {
        self.policy.ignored_rules()
    }

    #[must_use]
    pub fn access_refusals(&self, unverified_callers: bool) -> Vec<String> {
        self.policy.refusals(unverified_callers)
    }

    #[must_use]
    pub fn laws_only_actions_decide(&self) -> Vec<String> {
        let laws = match self.host.cell() {
            Ok(cell) => cell.owner().model().laws_only_actions_decide(),
            Err(refusal) => {
                return vec![format!(
                    "which laws only actions decide can't be read: {}",
                    refusal.explanation
                )];
            }
        };
        laws.into_iter()
            .map(|(law, types)| {
                format!(
                    "the law {law} reads a setting or a link, so only actions decide it. A save without an action isn't held to it. Types: {}",
                    types.join(", ")
                )
            })
            .collect()
    }

    #[must_use]
    pub fn marked_parts(&self) -> Vec<String> {
        let mut parts = self.own_marked_parts();
        match base_findings(&self.host, &self.changes.whenever_free()) {
            Ok(findings) => {
                let goals: BTreeSet<_> = findings
                    .iter()
                    .filter(|found| {
                        let span = found.span.as_ref();
                        span.is_some_and(|span| span.pointer.contains("/goals/"))
                    })
                    .map(|found| format!("{}{KEEPS_RUNNING}", found.message))
                    .collect();
                parts.retain(|part| !goals.contains(part));
                parts.extend(
                    self.marked_lines(
                        findings
                            .iter()
                            .map(|found| (found.code.as_str(), found.message.as_str())),
                        (
                            STAYS_IN_BASE,
                            UNREAD_STAYS_IN_BASE,
                            LAW_STAYS_IN_BASE,
                            SHAPE_STAYS_IN_BASE,
                        ),
                    ),
                );
            }
            Err(refusal) => parts.push(format!(
                "the base of the installed definitions could not be checked: {}",
                refusal.explanation
            )),
        }
        parts
    }

    fn own_marked_parts(&self) -> Vec<String> {
        if let Some((version, known)) = &self.marked_parts
            && self
                .active_definitions_version()
                .is_ok_and(|active| active == *version)
        {
            return known.clone();
        }
        match admit_installed(&self.host, &self.changes.whenever_free()) {
            Ok(installed) => {
                let findings = installed.iter().flat_map(|set| set.diagnostics());
                self.marked_lines(
                    findings.map(|found| (found.code.as_str(), found.message.as_str())),
                    KEPT,
                )
            }
            Err(refusal) if refusal.diagnostics.is_empty() => vec![format!(
                "the installed definitions could not be checked: {}",
                refusal.explanation
            )],
            Err(refusal) => self.told(&refusal.diagnostics),
        }
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::{
        CellRuntime, DEFINITION_UNREADABLE, INTERFACE_NOT_MET, KEEPS_RUNNING, LAW_KEEPS_RUNNING,
        LAW_NOT_APPLIED, LAW_STAYS_IN_BASE, MARKED_PARTS, SHAPE_KEEPS_RUNNING, SHAPE_STAYS_IN_BASE,
        STAYS_IN_BASE, STILL_STARTS, UNREAD_KEEPS_RUNNING, UNREAD_STAYS_IN_BASE, WITHOUT_EFFECT,
    };
    use crate::authz::Authorizer;
    use crate::live::LiveCell as _;
    use crate::object_query::ObjectQueryParams;
    use crate::policy::{LocalActor, with_actor};
    use crate::principal::AttrValue;
    use crate::route_table::{ROUTE_TABLE, RouteEffect, installing};
    use crate::runtime::{DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
    use crate::scope::CellScope;
    use norn_cell::InstalledDefinitionInput;
    use norn_cell::earlier_install::with_earlier_install_checks;
    use norn_checker::object_types::codes::{LINK_PROPERTY_NEEDS_DEFAULT, MISSING_INTERFACE_LINK};
    use norn_checker::v2_ext::codes::{DECISION_MARKED, IFC_FLOW, MARKING_UNKNOWN};
    use norn_checker::{
        DiagnosticsDigest, EntityArtifactSetContext, ReceiptSources,
        check_artifact_set_with_receipt,
    };
    use norn_ir::{ActionRoot, ResourceLimitProfile, RuntimeValue};
    use norn_kernel::{ActionDenial, ActionReadTypeAuthzRequest};
    use serde_json::{Value, json, value::RawValue};
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::OnceLock;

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
        stored_beside(artifacts, &[])
    }

    fn stored_beside(own: &[Value], base: &[Value]) -> Test<InstalledDefinitionInput> {
        let values = own
            .iter()
            .chain(base)
            .map(|artifact| RuntimeValue::from_json_text(artifact.to_string()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        let (own, base) = values.split_at(own.len());
        let sources = ReceiptSources::new(own, base).map_err(|error| error.to_string())?;
        let checked = check_artifact_set_with_receipt(
            &sources,
            &EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base: sources.base(),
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
                    .filter(|finding| finding.severity == norn_ir::DiagnosticSeverity::Error)
                    .all(|finding| MARKED_PARTS
                        .iter()
                        .chain(WITHOUT_EFFECT.iter())
                        .chain(INTERFACE_NOT_MET.iter())
                        .chain([&LINK_PROPERTY_NEEDS_DEFAULT, &LAW_NOT_APPLIED])
                        .any(|code| finding.code == *code))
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

    fn open_at(
        path: &std::path::Path,
        artifacts: &[Value],
    ) -> Test<Result<CellRuntime<norn_cell::engine::NativeEngine>, super::Refusal>> {
        let app_artifacts = raw(artifacts)?;
        let packs = LocalCellPacks {
            app_artifacts: &app_artifacts,
            ..LocalCellPacks::default()
        };
        let scope = CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        };
        Ok(CellRuntime::open_file(path, scope, 1_000, &packs))
    }

    fn with_a_law_no_save_applies(version: &str) -> Vec<Value> {
        let truth = json!({"kind": "bool"});
        let mut pack = pack("1.0.0", &[rule("item", "demo.Item")]);
        pack.push(artifact(
            "demo.always.law",
            "law",
            version,
            &json!({"id": "demo.always", "lawVersion": "0.1", "owner": "demo",
                "severity": "error", "subject": "demo.Item", "modality": {"kind": "always"},
                "response": {"kind": "predicate", "expression": {"params": [], "body": {
                    "result": 0, "lets": [{"id": 0, "ty": truth, "op": {"kind": "const",
                        "value": {"kind": "bool", "value": true}}}]}}}}),
        ));
        pack
    }

    fn with_a_link_left_out(version: &str) -> Vec<Value> {
        let mut pack = pack("1.0.0", &[rule("item", "demo.Item")]);
        pack.push(artifact(
            "demo.asks.interface",
            "entity",
            "1.0.0",
            &json!({"entityVersion": "2.0", "interface": {
                "name": "demo.Asks", "properties": [],
                "links": [{"id": "item", "target": "demo.Item",
                    "cardinality": {"to": "one", "from": "many", "required": true}}]
            }}),
        ));
        pack.push(artifact(
            "demo.bare.entity",
            "entity",
            version,
            &json!({"entityVersion": "2.0", "objectType": {
                "name": "demo.Bare", "implements": ["demo.Asks"],
                "properties": [{"id": "name", "type": {"kind": "text"}}]
            }}),
        ));
        pack
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Flaw {
        Law,
        Link,
    }

    impl Flaw {
        fn pack(self, version: &str) -> Vec<Value> {
            match self {
                Self::Law => with_a_law_no_save_applies(version),
                Self::Link => with_a_link_left_out(version),
            }
        }

        const fn told(self) -> (&'static str, &'static str, &'static str) {
            match self {
                Self::Law => (LAW_NOT_APPLIED, LAW_KEEPS_RUNNING, LAW_STAYS_IN_BASE),
                Self::Link => (
                    MISSING_INTERFACE_LINK,
                    SHAPE_KEEPS_RUNNING,
                    SHAPE_STAYS_IN_BASE,
                ),
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Started {
        WithoutSource,
        Unchanged,
        WithAnother,
        WithItChanged,
        New,
        InTheBase,
    }

    #[test]
    fn only_what_is_installed_and_unchanged_may_keep_its_flaw() -> Test {
        let every = [
            Started::WithoutSource,
            Started::Unchanged,
            Started::WithAnother,
            Started::WithItChanged,
            Started::New,
            Started::InTheBase,
        ];
        let domain = [Flaw::Law, Flaw::Link]
            .into_iter()
            .flat_map(|flaw| every.map(|started| (flaw, started)));
        norn_testkit::finite::check_oracle(domain, |(flaw, started)| {
            let directory = tempfile::tempdir()?;
            let (code, runs, stays) = flaw.told();
            let stored = flaw.pack("1.0.0");
            match started {
                Started::New => {}
                Started::InTheBase => {
                    let input = stored_beside(&[], &stored)?;
                    with_earlier_install_checks(|| stored_in(&directory, input))?;
                }
                Started::WithoutSource
                | Started::Unchanged
                | Started::WithAnother
                | Started::WithItChanged => {
                    with_earlier_install_checks(|| stored_as_installed(&directory, &stored))?;
                }
            }
            let source = match started {
                Started::WithoutSource | Started::InTheBase => Vec::new(),
                Started::Unchanged | Started::New => stored,
                Started::WithAnother => {
                    let mut source = stored;
                    source.push(note());
                    source
                }
                Started::WithItChanged => flaw.pack("1.0.1"),
            };
            let told = opened(&directory, &source)?.map(|runtime| runtime.marked_parts());
            let end = match started {
                Started::New | Started::WithItChanged => None,
                Started::InTheBase => Some(stays),
                Started::WithoutSource | Started::Unchanged | Started::WithAnother => Some(runs),
            };
            match (told, end) {
                (Ok(lines), Some(end)) => {
                    let ends = lines.iter().filter(|line| line.ends_with(end)).count();
                    assert_eq!(
                        (lines.len(), ends),
                        (1, 1),
                        "{flaw:?} {started:?} {lines:?}"
                    );
                }
                (Err(refusal), None) => {
                    let found = refusal.diagnostics.iter();
                    let codes: Vec<&str> = found.map(|found| found.code.as_str()).collect();
                    assert!(codes.contains(&code), "{flaw:?} {started:?} {codes:?}");
                }
                (Ok(lines), None) => return Err(format!("{flaw:?} {started:?} {lines:?}").into()),
                (Err(refusal), Some(_)) => return Err(refusal.explanation.into()),
            }
            Ok(())
        })
    }

    fn check_other_store(stored: u32, engine: u32, code: &str, advice: &str) -> Test {
        use norn_cell::engine::{SqlEngine as _, SqlValue};
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("cell.db");
        let pack = pack("1.0.0", &[rule("item", "demo.Item")]);
        drop(open_at(&path, &pack)?.map_err(|refusal| refusal.explanation)?);
        let stamp = serde_json::to_string(&norn_cell::engine_release::EngineStamp::of(stored))?;
        let store =
            norn_cell::engine::NativeEngine::open(&path, norn_cell::StoreOptions::default())?;
        store.execute(
            "UPDATE _norn_meta SET value = ?1 WHERE key = ?2",
            &[
                SqlValue::Text(stamp),
                SqlValue::Text(norn_cell::engine_release::STAMP_KEY.to_owned()),
            ],
        )?;
        drop(store);
        let before = std::fs::read(&path)?;
        let refusal = open_at(&path, &pack)?
            .err()
            .ok_or("the store of another engine opened")?;
        assert_eq!(refusal.code, code);
        for part in [&stored.to_string(), &engine.to_string(), advice] {
            assert!(
                refusal.explanation.contains(part),
                "{}",
                refusal.explanation
            );
        }
        assert!(std::fs::read(&path)? == before);
        Ok(())
    }

    #[hegel::test(crate::hegel_cases(8))]
    fn a_store_from_another_engine_is_left_unchanged_and_names_both_versions(tc: hegel::TestCase) {
        use norn_cell::engine_release::{STORAGE_VERSION, THIS_ENGINE};
        let above = tc.draw(crate::ints(1_u32, 1_000));
        let newer = THIS_ENGINE.reads_through.saturating_add(above);
        let older = tc.draw(crate::ints(
            STORAGE_VERSION,
            THIS_ENGINE.upgrades_from.saturating_sub(1),
        ));
        for (stored, engine, code, advice) in [
            (
                newer,
                THIS_ENGINE.reads_through,
                norn_checker::ENGINE_DOWNGRADE,
                "open it with",
            ),
            (
                older,
                THIS_ENGINE.storage,
                norn_checker::ENGINE_UPGRADE_UNSUPPORTED,
                "norn cell convert",
            ),
        ] {
            if let Err(error) = check_other_store(stored, engine, code, advice) {
                panic!("{error}");
            }
        }
    }

    fn entity(id: &str, object: &Value) -> Value {
        artifact(
            id,
            "entity",
            "1.0.0",
            &json!({"entityVersion": "2.0", "objectType": object}),
        )
    }

    fn papers(rules: &[Value]) -> Vec<Value> {
        vec![
            entity(
                "demo.Paper.entity",
                &json!({"name": "demo.Paper", "properties": [
                    {"id": "label", "type": {"kind": "text"}},
                ]}),
            ),
            entity(
                "demo.Letter.entity",
                &json!({"name": "demo.Letter", "extends": "demo.Paper", "properties": []}),
            ),
            artifact(
                "demo.desk.policy",
                "policy",
                "1.0.0",
                &json!({"accessVersion": "0.1", "policyId": "demo.desk", "rules": rules}),
            ),
        ]
    }

    #[test]
    fn an_installed_rule_on_a_built_in_type_is_ignored_and_reported_but_never_reinstalled() -> Test
    {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("cell.db");
        let open = |artifacts: &[Value]| open_at(&path, artifacts);
        let good = [rule("item", "demo.Item")];
        let bad = [rule("item", "demo.Item"), rule("calls", "norn.ActionCall")];

        let runtime = open(&pack("1.0.0", &good))?.map_err(|refusal| refusal.explanation)?;
        assert_eq!(runtime.ignored_rules(), [""; 0]);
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
            let ignored = runtime.ignored_rules();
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
                .any(|diagnostic| diagnostic.code == "artifact_set.policy.built_in_target")
        );

        for startup in [pack("1.0.0", &good), Vec::new()] {
            let repaired = open(&startup)?.map_err(|refusal| refusal.explanation)?;
            assert_eq!(repaired.ignored_rules(), [""; 0]);
        }
        Ok(())
    }

    #[test]
    fn a_name_nobody_declares_is_refused_when_new_and_only_reported_when_stored() -> Test {
        let reader = |id: &str, resource: &str, role: &str| {
            let mut read = rule(id, resource);
            read["allOf"] = json!([{"role": {"anyOf": [role]}}]);
            read
        };
        let letters = reader("letters", "demo.Letter", "clerk");
        let limit = reader("limit", "demo.Paper", "chief");
        let typo = reader("limit", "demo.Papre", "chief");
        let mut call = rule("call", "demo.Letter");
        call["actions"] = json!(["demo.gone"]);
        for (bad, name) in [
            (vec![letters.clone(), typo], "demo.Papre"),
            (vec![letters.clone(), limit.clone(), call], "demo.gone"),
        ] {
            let directory = tempfile::tempdir()?;
            let open =
                |file: &str, artifacts: &[Value]| open_at(&directory.path().join(file), artifacts);
            let bad = papers(&bad);
            let good = papers(&[letters.clone(), limit.clone()]);
            let refused = open("new.db", &bad)?.err().ok_or("installed")?;
            assert!(
                refused
                    .diagnostics
                    .iter()
                    .any(|finding| finding.message.contains(name))
            );

            let clerk = LocalActor::new("casey", vec!["clerk".to_owned()]);
            let sees = |runtime: &CellRuntime<norn_cell::engine::NativeEngine>| {
                let (_, scope) = runtime.startup_owner();
                runtime
                    .query_objects(
                        &scope,
                        Some(&clerk),
                        "demo.Letter",
                        &ObjectQueryParams::default(),
                    )
                    .is_ok()
            };
            let runtime = said(open("old.db", &good)?)?;
            assert_eq!(runtime.ignored_rules(), [""; 0]);
            assert!(!sees(&runtime));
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
            for startup in [Vec::new(), bad] {
                let runtime = said(open("old.db", &startup)?)?;
                assert!(matches!(&runtime.ignored_rules()[..], [only] if only.contains(name)));
            }

            let runtime = said(open("old.db", &[])?)?;
            let (_, scope) = runtime.startup_owner();
            let owner = LocalActor::owner("casey").attested();
            let apply = |artifacts: &[Value]| -> Test<_> {
                let version = said(runtime.active_definitions_version())?.ok_or("no version")?;
                let body = json!({"artifacts": artifacts, "expectedVersion": version}).to_string();
                Ok(runtime.apply_definitions(&scope, Some(&owner), &body))
            };
            let other = [entity(
                "demo.Note.entity",
                &json!({"name": "demo.Note", "properties": [
                    {"id": "label", "type": {"kind": "text"}},
                ]}),
            )];
            let policy = good.last().cloned().ok_or("no policy")?;
            assert!(apply(&other)?.is_err());
            said(apply(&[policy])?)?;
            assert_eq!(runtime.ignored_rules(), [""; 0]);
            assert!(!sees(&runtime));
            said(apply(&other)?)?;
        }
        Ok(())
    }

    fn setting(name: &str, from: &str, to: Option<&str>) -> Value {
        let mut payload = json!({"settingVersion": "0.1", "settingKey": format!("demo.{name}"),
            "valueType": "boolean", "value": true, "effectiveFrom": from,
            "review": {"state": "active"}, "scopeRequired": []});
        if let (Some(to), Some(fields)) = (to, payload.as_object_mut()) {
            fields.insert("effectiveTo".to_owned(), json!(to));
        }
        artifact(
            &format!("demo.{name}.setting"),
            "setting",
            "1.0.0",
            &payload,
        )
    }

    #[test]
    fn setup_plan_and_apply_name_every_setting_whose_date_cannot_be_read() -> Test {
        use norn_cell::engine::SqlEngine as _;
        let directory = tempfile::tempdir()?;
        let good = pack("1.0.0", &[rule("item", "demo.Item")]);
        let unreadable = [
            setting("rate", "soon", None),
            setting("limit", "2026-01-01", Some("2026-02-30")),
        ];
        let names_both = |refusal: &super::Refusal| {
            let named = ["demo.rate (effectiveFrom", "demo.limit (effectiveTo"];
            assert_eq!(refusal.status, 422, "{refusal:?}");
            assert!(
                named.iter().all(|name| refusal
                    .diagnostics
                    .iter()
                    .any(|found| found.message.contains(name))),
                "{refusal:?}"
            );
        };
        let first: Vec<Value> = good.iter().chain(&unreadable).cloned().collect();
        let new = directory.path().join("new.db");
        let refused = open_at(&new, &first)?;
        names_both(&refused.err().ok_or("installed")?);
        let engine =
            norn_cell::engine::NativeEngine::open(&new, norn_cell::StoreOptions::default())?;
        let written = engine.query("SELECT name FROM sqlite_master", &[])?;
        assert!(written.is_empty(), "{written:?}");

        let runtime = said(open_at(&directory.path().join("cell.db"), &good)?)?;
        let (_, scope) = runtime.startup_owner();
        let owner = LocalActor::owner("casey").attested();
        let version = said(runtime.active_definitions_version())?.ok_or("no version")?;
        for context in [None, Some("a".repeat(64))] {
            let mut body = json!({"artifacts": unreadable, "expectedVersion": version});
            if let Some(context) = context {
                body["impactContext"] = json!(context);
            }
            let refused = runtime.plan_definitions(&scope, Some(&owner), &body.to_string());
            let refused = refused.err().ok_or("planned")?;
            assert_eq!(refused.code, "defs.refused");
            names_both(&refused);
        }
        let body = json!({"artifacts": unreadable, "expectedVersion": version}).to_string();
        let refused = runtime.apply_definitions(&scope, Some(&owner), &body);
        let refused = refused.err().ok_or("applied")?;
        assert_eq!(refused.code, "defs.refused");
        names_both(&refused);
        assert_eq!(said(runtime.active_definitions_version())?, Some(version));

        let faulty = [
            setting("rate", "2026-01-02", Some("2026-01-01")),
            setting("limit", "2026-01-01", None),
        ];
        let body = json!({"artifacts": faulty, "expectedVersion": version}).to_string();
        let plan = said(runtime.plan_definitions(&scope, Some(&owner), &body))?;
        let warned: Vec<_> = plan
            .diagnostics
            .iter()
            .filter(|found| found.code.starts_with("setting.dates."))
            .map(|found| (found.code.as_str(), found.severity.as_str()))
            .collect();
        assert_eq!(warned, [("setting.dates.never_in_force", "warning")]);
        Ok(())
    }

    #[test]
    fn law_removal_needs_an_explicit_authorized_recorded_approval() -> Test {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("cell.db");
        let mut initial = pack("1.0.0", &[rule("item", "demo.Item")]);
        let mut candidate = pack("1.1.0", &[rule("item", "demo.Item")]);
        let initial_type = initial
            .first_mut()
            .and_then(|item| item.pointer_mut("/payload/objectType"))
            .and_then(Value::as_object_mut)
            .ok_or("missing initial type")?;
        initial_type.insert("invariants".into(), json!([{
            "id":"available", "classification":"integrity", "message":"must be available",
            "rule":{"ruleId":"available","ruleVersion":"3","params":{},"output":{"kind":"bool"},
                "program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},
                "op":{"kind":"read","path":{"alias":"self","property":"available"}}}],"result":0}}}
        }]));
        let candidate = candidate.first_mut().ok_or("missing candidate")?;
        let candidate_type = candidate
            .pointer_mut("/payload/objectType")
            .and_then(Value::as_object_mut)
            .ok_or("missing candidate type")?;
        for object in [initial_type, candidate_type] {
            object.insert(
                "properties".into(),
                json!([{"id":"available","type":{"kind":"boolean"}}]),
            );
        }
        let runtime = said(open_at(&path, &initial)?)?;
        let (_, scope) = runtime.startup_owner();
        let owner = LocalActor::owner("casey").attested();
        let member = LocalActor::new("dana", vec!["member".to_owned()]).attested();
        let active = said(runtime.host.active_definitions())?.ok_or("no definitions")?;
        let mut change = json!({"artifacts":[candidate],"expectedVersion":active.version});
        let denied = runtime
            .plan_definitions(&scope, Some(&owner), &change.to_string())
            .err()
            .ok_or("removal planned without approval")?;
        assert_eq!(denied.code, "defs.refused");
        assert!(
            denied
                .diagnostics
                .iter()
                .any(|d| d.code == "verification.upgrade.law_lock")
        );
        let refusal_status = |actor: &LocalActor, body: &Value| {
            runtime
                .apply_definitions(&scope, Some(actor), &body.to_string())
                .err()
                .map(|error| error.status)
        };
        assert_eq!(refusal_status(&owner, &change), Some(422));
        change
            .as_object_mut()
            .ok_or("missing change")?
            .insert("approvedLawChanges".into(), json!(["demo.item.other"]));
        assert_eq!(refusal_status(&owner, &change), Some(422));
        *change
            .get_mut("approvedLawChanges")
            .ok_or("missing approval")? = json!(["demo.item.available"]);
        assert_eq!(refusal_status(&member, &change), Some(403));
        let unverified = LocalActor::owner("unverified");
        assert_eq!(refusal_status(&unverified, &change), Some(403));
        change
            .as_object_mut()
            .ok_or("missing change")?
            .insert("impactContext".into(), json!("c".repeat(64)));
        let plan = said(runtime.plan_definitions(&scope, Some(&owner), &change.to_string()))?;
        change.as_object_mut().ok_or("missing change")?.insert(
            "expectedSnapshot".into(),
            json!(plan.impact_snapshot.ok_or("no snapshot")?),
        );
        let mut changed = change.clone();
        *changed
            .get_mut("approvedLawChanges")
            .ok_or("missing approval")? = json!([]);
        assert_eq!(refusal_status(&owner, &changed), Some(409));
        let applied = said(runtime.apply_definitions(&scope, Some(&owner), &change.to_string()))?;
        let install = said(runtime.host.cell())?
            .owner()
            .export_record(applied.commit_seq)?
            .and_then(|record| record.definition_install)
            .ok_or("missing install")?;
        assert_eq!(
            install.diff.get("approvedLawChanges"),
            Some(change.get("approvedLawChanges").ok_or("missing approval")?)
        );
        assert_eq!(install.diff.get("approvedBy"), Some(&json!("casey")));
        assert_eq!(
            install.diff.get("previousReceiptSha256"),
            Some(&json!(active.receipt_sha256))
        );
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

    const FLOWS: [(&str, &str, &str, &str); 4] = [
        (
            "depot.Crate.entity",
            "/views/0/filter/program/body/lets/0/op/path/property",
            "\"shown\"",
            "/v1/views/depot.large",
        ),
        (
            "depot.arm.action",
            "/action/timers/0/at/property",
            "\"opens\"",
            "/v2/actions/depot.arm",
        ),
        (
            "depot.copy.action",
            "/action/writes/0/rule/program/body/lets/0/op/path/property",
            "\"shown\"",
            "/v2/actions/depot.copy",
        ),
        (
            "depot.Mandate.entity",
            "/object/properties/company_id/markings",
            "[]",
            "/v2/actions/depot.close",
        ),
    ];

    const OPEN: [bool; 4] = [false; 4];
    const GOAL: &str = "depot.balance.held: ";
    const OBJECT_FORM: &str = "/payload/extensions/norn.v2~11.0.0";

    fn found<'a>(pack: &'a mut [Value], id: &str, place: &str) -> Test<&'a mut Value> {
        pack.iter_mut()
            .find(|artifact| artifact.get("artifactId") == Some(&json!(id)))
            .and_then(|artifact| artifact.pointer_mut(place))
            .ok_or_else(|| format!("{id} has no {place}").into())
    }

    fn without(place: &mut Value, member: &str) -> Test {
        let fields = place.as_object_mut().ok_or("not an object")?;
        fields.remove(member).ok_or("no such member")?;
        Ok(())
    }

    fn depot(version: &str, marked: [bool; 4]) -> Test<Vec<Value>> {
        let mut pack: Vec<Value> =
            serde_json::from_str(include_str!("../../tests/fixtures/marked_flows.json"))?;
        *found(&mut pack, "depot.close.action", "/version")? = json!(version);
        for ((id, place, unmarked, _), marked) in FLOWS.into_iter().zip(marked) {
            *found(&mut pack, id, "/version")? = json!(version);
            if !marked {
                *found(&mut pack, id, &format!("{OBJECT_FORM}{place}"))? =
                    serde_json::from_str(unmarked)?;
            }
        }
        Ok(pack)
    }

    fn undecided(mut pack: Vec<Value>, marked: [bool; 4]) -> Test<Vec<Value>> {
        let [.., decision] = marked;
        if decision {
            *found(
                &mut pack,
                "depot.Mandate.entity",
                &format!("{OBJECT_FORM}/object/properties/company_id/markings"),
            )? = json!(["depot.private"]);
            let action = found(
                &mut pack,
                "depot.close.action",
                &format!("{OBJECT_FORM}/action"),
            )?;
            without(action, "decisionBasis")?;
            without(action, "systemParams")?;
        }
        Ok(pack)
    }

    type Opened = Result<CellRuntime<norn_cell::engine::NativeEngine>, super::Refusal>;

    fn opened(directory: &tempfile::TempDir, pack: &[Value]) -> Test<Opened> {
        let app_artifacts = raw(pack)?;
        let packs = LocalCellPacks {
            app_artifacts: &app_artifacts,
            ..LocalCellPacks::default()
        };
        let scope = CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        };
        let path = directory.path().join("cell.db");
        let engine = norn_cell::engine::NativeEngine::open_unsynced(
            &path,
            norn_cell::StoreOptions::default(),
        )
        .map_err(|error| super::Refusal::from_open_error(&error));
        Ok(engine.and_then(|engine| {
            CellRuntime::open_engine(engine, scope, DEFAULT_LOCAL_CLOCK_MS, &packs, None)
        }))
    }

    fn snapshot_dir(
        setup: impl FnOnce(&tempfile::TempDir) -> Test<CellRuntime<norn_cell::engine::NativeEngine>>,
    ) -> Test<Vec<u8>> {
        let directory = tempfile::tempdir()?;
        let runtime = setup(&directory)?;
        let _ = said(runtime.checkpoint_wal_truncate())?;
        drop(runtime);
        Ok(std::fs::read(directory.path().join("cell.db"))?)
    }

    fn restore_db(directory: &tempfile::TempDir, bytes: &[u8]) -> Test {
        Ok(std::fs::write(directory.path().join("cell.db"), bytes)?)
    }

    fn linked_base_db() -> Test<&'static [u8]> {
        static DB: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
        match DB.get_or_init(|| {
            snapshot_dir(|directory| said(opened(directory, &linked("1.0.0")?)?))
                .map_err(|error| error.to_string())
        }) {
            Ok(bytes) => Ok(bytes.as_slice()),
            Err(error) => Err(error.as_str().into()),
        }
    }

    fn depot_accepted(copied: bool) -> Vec<(&'static str, (String, Value))> {
        let issued = json!({"amount": 900, "due": "2030-01-02"});
        let none = json!({});
        let mut accepted = vec![
            ("clerk", call("clerk", "one", "issue", &issued, "issue")),
            ("clerk", call("clerk", "two", "issue", &issued, "second")),
            ("clerk", call("clerk", "three", "issue", &issued, "third")),
            ("clerk", call("clerk", "two", "grant", &none, "grant")),
            ("auditor", call("auditor", "two", "grant", &none, "own")),
            ("clerk", call("clerk", "two", "close", &none, "early")),
        ];
        if copied {
            accepted.push(("clerk", call("clerk", "two", "copy", &none, "early")));
        }
        accepted
    }

    fn depot_base_db(copied: bool) -> Test<&'static [u8]> {
        static PLAIN: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
        static COPIED: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
        let slot = if copied { &COPIED } else { &PLAIN };
        let build = || {
            snapshot_dir(|directory| {
                let runtime = said(opened(directory, &depot("1.0.0", OPEN)?)?)?;
                for (role, (path, body)) in depot_accepted(copied) {
                    let (status, told) = asked(&runtime, role, &path, &body)?;
                    assert_eq!(status, 200, "{path} {told}");
                }
                Ok(runtime)
            })
        };
        match slot.get_or_init(|| build().map_err(|error| error.to_string())) {
            Ok(bytes) => Ok(bytes.as_slice()),
            Err(error) => Err(error.as_str().into()),
        }
    }

    fn stored_as_installed(directory: &tempfile::TempDir, pack: &[Value]) -> Test {
        stored_in(directory, stored_as_admitted(pack)?)
    }

    fn named_alike_in_the_base(pack: &[Value], told: &[String]) -> Test {
        let directory = tempfile::tempdir()?;
        stored_in(&directory, stored_beside(&[], pack)?)?;
        let in_base = said(opened(&directory, &[])?)?.marked_parts();
        let different = BTreeSet::from_iter(&in_base).len();
        assert_eq!(in_base.len(), different, "{in_base:?}");
        let parts = |lines: &[String], ends: [&str; 2]| {
            let parts = lines.iter().map(|line| {
                let part = ends.iter().find_map(|end| line.strip_suffix(*end));
                part.map(str::to_owned).ok_or_else(|| line.clone())
            });
            parts.collect::<Result<BTreeSet<_>, _>>()
        };
        assert_eq!(
            parts(&in_base, [STAYS_IN_BASE, UNREAD_STAYS_IN_BASE])?,
            parts(told, [KEEPS_RUNNING, UNREAD_KEEPS_RUNNING])?
        );
        let directory = tempfile::tempdir()?;
        stored_in(&directory, stored_beside(&[note()], &with_a_goal(pack)?)?)?;
        let beside = said(opened(&directory, &[])?)?.marked_parts();
        let (goal, others): (Vec<_>, Vec<_>) =
            beside.into_iter().partition(|line| line.starts_with(GOAL));
        let stays = goal.iter().filter(|line| line.ends_with(STAYS_IN_BASE));
        assert_eq!((goal.len(), stays.count()), (1, 1), "{goal:?}");
        assert_eq!(others, in_base);
        Ok(())
    }

    fn note() -> Value {
        json!({
            "artifactId": "yard.Note.entity", "dependencies": [], "irVersion": "0.1",
            "kind": "entity", "lifecycle": "draft", "name": "Note", "namespace": "yard",
            "payload": {
                "entityVersion": "2.0",
                "extensions": {"norn.v2/1.0.0": {"object": {
                    "name": "yard.Note",
                    "properties": {"line": {"type": {"kind": "text", "maxBytes": 64}}},
                    "scope": ["org", "environment"],
                    "version": "1.0.0"
                }}},
                "objectType": {
                    "name": "yard.Note",
                    "properties": [{"id": "line", "type": {"kind": "text"}}]
                }
            },
            "provenance": {"source": "authoring_sdk", "sourcePath": "notes.ts"},
            "scope": {"environmentId": "dev", "orgId": "org_demo"},
            "version": "1.0.0"
        })
    }

    fn with_a_goal(pack: &[Value]) -> Test<Vec<Value>> {
        let mut pack = pack.to_vec();
        let views = found(
            &mut pack,
            "depot.Crate.entity",
            &format!("{OBJECT_FORM}/views"),
        )?;
        views.as_array_mut().ok_or("no views")?.push(json!({
            "access": "depot.desk", "defaultLimit": 1, "from": "depot.Crate", "maxLimit": 1,
            "select": [{
                "name": "crates",
                "ty": {"hi": 1_000_000, "kind": "int", "lo": 0},
                "value": {"fun": "count", "kind": "aggregate"}
            }],
            "viewId": "depot.tally"
        }));
        found(&mut pack, "depot.audit.policy", OBJECT_FORM)?["goals"] = json!([{
            "access": "depot.audit", "constraints": [], "goalId": "depot.balance",
            "objectives": [{
                "column": "crates", "direction": "max", "id": "held", "maxWeight": 2,
                "minWeight": 0, "per": "1", "unit": "crate", "view": "depot.tally", "weight": 1
            }]
        }]);
        Ok(pack)
    }

    fn stored_in(directory: &tempfile::TempDir, mut input: InstalledDefinitionInput) -> Test {
        let runtime = said(opened(directory, &[])?)?;
        let version = said(runtime.active_definitions_version())?.ok_or("no version")?;
        input.installed_at = runtime.clock_ms().saturating_add(1_000);
        said(
            runtime
                .host
                .install_definitions_with(None, input, Some(version), |_| Ok(()), &[]),
        )?;
        Ok(())
    }

    fn person(role: &str) -> LocalActor {
        let held = [
            ("mandate_org", "org_demo"),
            ("mandate_env", "dev"),
            ("mandate_type", "depot.Mandate"),
            ("mandate_id", role),
            ("mandate_version", "1"),
            ("mandate_action", "depot.close"),
            ("company_id", "north"),
        ];
        let held = held
            .into_iter()
            .map(|(name, value)| (name.to_owned(), AttrValue::String(value.to_owned())))
            .collect();
        LocalActor::new(role, vec![role.to_owned(), "clerk".to_owned()])
            .with_attributes(held)
            .with_auth_method("password")
            .attested()
    }

    fn asked(
        runtime: &CellRuntime<norn_cell::engine::NativeEngine>,
        role: &str,
        path: &str,
        body: &Value,
    ) -> Test<(u16, Value)> {
        let request = HttpRequest {
            method: if body.is_null() { "GET" } else { "POST" }.to_owned(),
            path: path.to_owned(),
            query: "orgId=org_demo&environmentId=dev".to_owned(),
            headers: BTreeMap::new(),
            body: if body.is_null() {
                String::new()
            } else {
                body.to_string()
            },
        };
        let answer = runtime.dispatch(&request, Some(&person(role)));
        Ok((answer.status, serde_json::from_str(&answer.body)?))
    }

    fn call(role: &str, on: &str, action: &str, input: &Value, key: &str) -> (String, Value) {
        let ids = match action {
            "close" => json!({"crate": on, "mandate": role}),
            "grant" => json!({"mandate": role}),
            _ => json!({"crate": on}),
        };
        (
            format!("/v2/actions/depot.{action}"),
            json!({"ids": ids, "input": input, "idempotencyKey": key}),
        )
    }

    fn unexpected(
        runtime: &CellRuntime<norn_cell::engine::NativeEngine>,
        marked: [bool; 4],
        all: bool,
    ) -> Test<String> {
        let none = json!({});
        let mut wrong = Vec::new();
        for ((_, _, _, path), marked) in FLOWS.into_iter().zip(marked) {
            if !(all || marked) {
                continue;
            }
            let served = if path.starts_with("/v1/") && !cfg!(feature = "datafusion") {
                501
            } else if marked {
                403
            } else {
                200
            };
            let action = path.strip_prefix("/v2/actions/depot.");
            let on = if action == Some("close") {
                "three"
            } else {
                "one"
            };
            let refusal = if action == Some("arm") {
                "ifc.v2.uncleared"
            } else {
                "ifc.v2.flow"
            };
            for role in ["clerk", "auditor"] {
                if role == "auditor" && !marked {
                    continue;
                }
                let body =
                    action.map_or(Value::Null, |action| call(role, on, action, &none, role).1);
                let (status, told) = asked(runtime, role, path, &body)?;
                let code = |place| told.pointer(place).and_then(Value::as_str);
                let expected = if role == "auditor" && path.starts_with("/v1/") {
                    status != 500
                } else if status == 403 && path.starts_with("/v1/") {
                    served == 403 && code("/code") == Some("view.withheld")
                } else if status == 403 {
                    served == 403 && code("/refusal/code") == Some(refusal)
                } else {
                    status == served
                };
                if !expected {
                    wrong.push(format!("{role} {path} {status} {told}"));
                }
            }
        }
        Ok(wrong.join("\n"))
    }

    fn refuses_one_more_marked_field(
        directory: &tempfile::TempDir,
        mut pack: Vec<Value>,
        decision: bool,
    ) -> Test {
        let mandate = "depot.Mandate.entity";
        *found(&mut pack, mandate, "/version")? = json!("1.0.3");
        found(
            &mut pack,
            mandate,
            &format!("{OBJECT_FORM}/object/properties/principal_id"),
        )?
        .as_object_mut()
        .ok_or("no principal")?
        .insert("markings".to_owned(), json!(["depot.private"]));
        let fields = if decision {
            "these are marked: depot.Mandate.company_id, depot.Mandate.principal_id"
        } else {
            "these are marked: depot.Mandate.principal_id"
        };
        let Err(refusal) = opened(directory, &pack)? else {
            return Err("one more marked field was accepted".into());
        };
        assert!(
            refusal
                .diagnostics
                .iter()
                .any(|told| told.severity == "error"
                    && told.code == DECISION_MARKED
                    && told.message.ends_with(fields)),
            "{refusal:?}"
        );
        Ok(())
    }

    fn starts_above_the_limit(
        directory: &tempfile::TempDir,
        installed: &[Value],
        told: &BTreeSet<String>,
    ) -> Test {
        let mut runtime = said(opened(directory, &[])?)?;
        runtime.changes = crate::change_lock::ChangeLock::at_most(1);
        let mut same_size = installed.to_vec();
        *found(&mut same_size, "depot.Note.entity", "/version")? = json!("1.0.1");
        for artifacts in [installed, same_size.as_slice()] {
            runtime = said(runtime.apply_startup_pack(&raw(artifacts)?))?;
            assert_eq!(&BTreeSet::from_iter(runtime.marked_parts()), told);
        }
        Ok(())
    }

    fn starts_and_refuses(marked: [bool; 4], copied: bool) -> Test {
        let any = marked.contains(&true);
        let directory = tempfile::tempdir()?;
        restore_db(&directory, depot_base_db(copied)?)?;
        let accepted = depot_accepted(copied);
        let none = json!({});
        let stored = depot("1.0.1", marked)?;
        stored_as_installed(&directory, &stored)?;
        let count = marked.iter().filter(|marked| **marked).count();
        let mut with_another = stored.clone();
        with_another.push(artifact(
            "depot.Note.entity",
            "entity",
            "1.0.0",
            &json!({"entityVersion": "2.0", "objectType": {
                "name": "depot.Note", "properties": [{"id": "label", "type": {"kind": "text"}}],
            }}),
        ));
        for startup in [&[][..], stored.as_slice(), with_another.as_slice()] {
            let told = said(opened(&directory, startup)?)?.marked_parts();
            assert!(told.iter().all(|line| line.ends_with(KEEPS_RUNNING)));
            assert_eq!(told.len(), count, "{told:?}");
            if startup.is_empty() {
                named_alike_in_the_base(&stored, &told)?;
            }
        }
        let runtime = said(opened(&directory, &with_another)?)?;
        for (role, (path, body)) in &accepted {
            let (status, told) = asked(&runtime, role, path, body)?;
            assert_eq!(status, 200, "{path} {told}");
        }
        assert_eq!(unexpected(&runtime, marked, true)?, "");
        let told = BTreeSet::from_iter(runtime.marked_parts());
        let [.., decision] = marked;
        if decision {
            for (role, on, mandate) in [
                ("clerk", "three", "clerk"),
                ("clerk", "three", "auditor"),
                ("auditor", "two", "clerk"),
            ] {
                let (path, mut reused) = call(role, on, "close", &none, "early");
                reused.pointer_mut("/ids").ok_or("no ids")?["mandate"] = json!(mandate);
                let (status, told) = asked(&runtime, role, &path, &reused)?;
                let code = told.pointer("/refusal/code").and_then(Value::as_str);
                assert_eq!(
                    (status, code),
                    (403, Some("ifc.v2.flow")),
                    "{role} {mandate} {told}"
                );
            }
        }
        assert_eq!(
            told.iter().any(|line| line.contains("depot.close")),
            decision,
            "{told:?}"
        );
        drop(runtime);
        starts_above_the_limit(&directory, &with_another, &told)?;
        let mut only_the_type = stored;
        *found(&mut only_the_type, "depot.Mandate.entity", "/version")? = json!("1.0.2");
        let runtime = said(opened(&directory, &only_the_type)?)?;
        assert_eq!(BTreeSet::from_iter(runtime.marked_parts()), told);
        assert_eq!(unexpected(&runtime, marked, false)?, "");
        drop(runtime);
        refuses_one_more_marked_field(&directory, only_the_type, decision)?;
        let changed = opened(&directory, &depot("1.0.2", marked)?)?;
        assert_eq!(changed.is_err(), any);
        if let Err(refusal) = changed {
            assert!(refusal.explanation.contains(STILL_STARTS), "{refusal:?}");
        }
        let corrected = undecided(depot("1.0.3", OPEN)?, marked)?;
        let corrected = said(opened(&directory, &corrected)?)?;
        assert_eq!(corrected.marked_parts(), [""; 0]);
        Ok(())
    }

    #[derive(Debug, Clone)]
    enum Stated {
        ObjectType,
        ObjectForm,
        Unnamed,
        Undeclared,
        Interface(Value),
        Extends(&'static str, &'static str),
        Law(&'static str, &'static str),
        Link(Value),
        LinkField(Value),
        TypedLinkField,
        SharedLinkField,
        Links(Value),
    }

    fn stamps(version: &str, marks: &[&str]) -> Value {
        artifact(
            "depot.stamps.entity",
            "entity",
            version,
            &json!({"entityVersion": "2.0", "propertyTypes": [
                {"name": "depot.stamp", "type": {"kind": "text"}, "markings": marks}
            ]}),
        )
    }

    fn linked(version: &str) -> Test<Vec<Value>> {
        let mut pack = depot(version, OPEN)?;
        for interface in ["depot.Boxed.entity", "depot.Filed.entity"] {
            *found(&mut pack, interface, "/version")? = json!(version);
        }
        let id = "depot.Crate.entity";
        let cardinality = json!({"from": "many", "required": false, "to": "one"});
        found(&mut pack, id, "/payload/objectType")?["links"] = json!([
            {"id": "held", "target": "depot.Mandate", "cardinality": cardinality,
             "properties": [{"id": "since", "type": {"kind": "ref", "name": "depot.stamp"},
                "constraints": {"nullable": true}}]}
        ]);
        pack.push(stamps(version, &[]));
        let mut sealed = found(&mut pack, "depot.markings.entity", "/payload/markings/0")?.clone();
        for member in ["id", "label"] {
            *sealed.get_mut(member).ok_or("no such member")? = json!("depot.sealed");
        }
        found(&mut pack, "depot.markings.entity", "/payload/markings")?
            .as_array_mut()
            .ok_or("no markings")?
            .push(sealed);
        found(&mut pack, id, &format!("{OBJECT_FORM}/object"))?["links"] =
            json!({"held": {"target": "depot.Mandate", "cardinality": cardinality}});
        Ok(pack)
    }

    fn stating(version: &str, stated: &Stated) -> Test<Vec<Value>> {
        let mut pack = linked(version)?;
        let id = "depot.Crate.entity";
        let property = found(&mut pack, id, "/payload/objectType/properties")?
            .as_array_mut()
            .and_then(|all| {
                all.iter_mut()
                    .find(|property| property.get("id") == Some(&json!("amount")))
            })
            .ok_or("no amount")?;
        if !matches!(stated, Stated::ObjectType) {
            without(property, "markings")?;
        }
        if matches!(stated, Stated::TypedLinkField) {
            let field = "/payload/objectType/links/0/properties/0";
            found(&mut pack, id, field)?["markings"] = json!(["depot.private"]);
        }
        if matches!(stated, Stated::SharedLinkField) {
            let marked = "/payload/propertyTypes/0/markings";
            *found(&mut pack, "depot.stamps.entity", marked)? = json!(["depot.private"]);
        }
        let object = found(&mut pack, id, &format!("{OBJECT_FORM}/object"))?;
        if matches!(stated, Stated::ObjectType | Stated::Interface(_)) {
            let amount = object.pointer_mut("/properties/amount");
            without(amount.ok_or("no amount")?, "markings")?;
        }
        if matches!(stated, Stated::Unnamed) {
            without(object, "name")?;
        }
        if matches!(stated, Stated::Undeclared) {
            let company = object.pointer_mut("/properties/company_id");
            company
                .and_then(Value::as_object_mut)
                .ok_or("no company")?
                .insert("markings".to_owned(), json!(["depot.elsewhere"]));
        }
        if let Stated::Link(marks) = stated {
            object.pointer_mut("/links/held").ok_or("no link")?["markings"] = marks.clone();
        }
        if let Stated::LinkField(marks) = stated {
            object.pointer_mut("/links/held").ok_or("no link")?["properties"] =
                json!({"since": {"markings": marks}});
        }
        if let Stated::Links(links) = stated {
            object["links"] = links.clone();
        }
        let boxed = json!(["depot.Filed", "depot.Boxed"]);
        let named = if let Stated::Interface(named) = stated {
            Some(named)
        } else {
            matches!(stated, Stated::Extends(..) | Stated::Law(..)).then_some(&boxed)
        };
        if let Some(named) = named {
            object["implements"] = named.clone();
            without(found(&mut pack, id, "/payload/objectType")?, "implements")?;
            let states = ["expired", "open", "pending"];
            let boxed = found(&mut pack, "depot.Boxed.entity", "/payload/interface")?;
            boxed["properties"] = json!([
                {"id": "amount", "type": {"kind": "integer"}, "markings": ["depot.private"]},
                {"id": "status", "type": {
                    "kind": "enum", "values": states.map(|state| json!({"value": state}))
                }}
            ]);
            let law = |id: &str, state: &str| {
                json!({
                    "id": id, "classification": "integrity",
                    "message": "a box is never in this state", "rule": {
                        "ruleId": id, "ruleVersion": "3", "params": {},
                        "output": {"kind": "bool"},
                        "slice": [{"name": "self", "objectType": "depot.Boxed", "key": "triggerObject"}],
                        "program": {"params": [], "body": {"result": 2, "lets": [
                            {"id": 0, "ty": {"kind": "enum", "values": states},
                             "op": {"kind": "read", "path": {"alias": "self", "property": "status"}}},
                            {"id": 1, "ty": {"kind": "enum", "values": [state]},
                             "op": {"kind": "const", "value": {"kind": "enum", "value": state}}},
                            {"id": 2, "ty": {"kind": "bool"},
                             "op": {"kind": "bin", "fun": "ne", "lhs": 0, "rhs": 1}}
                        ]}}
                    }
                })
            };
            let mut laws = vec![law("never_pending", "pending")];
            if let Stated::Law(place, value) = stated {
                let mut unfit = law("never_open", "open");
                *unfit.pointer_mut(place).ok_or("no part")? = json!(value);
                laws.push(unfit);
            }
            boxed["invariants"] = json!(laws);
            if let Stated::Extends(owner, parent) = stated {
                found(&mut pack, owner, "/payload/interface")?["extends"] = json!([parent]);
            }
        }
        Ok(pack)
    }

    fn holds(value: &Value, wanted: i64) -> bool {
        match value {
            Value::Number(number) => number.as_i64() == Some(wanted),
            Value::String(text) => *text == wanted.to_string(),
            Value::Array(items) => items.iter().any(|item| holds(item, wanted)),
            Value::Object(fields) => fields.values().any(|field| holds(field, wanted)),
            Value::Null | Value::Bool(_) => false,
        }
    }

    fn other_types_still_change(stored: InstalledDefinitionInput, broken: &str) -> Test {
        let directory = tempfile::tempdir()?;
        restore_db(&directory, linked_base_db()?)?;
        stored_in(&directory, stored)?;
        let named = |artifact: Value, after: &[&str], gone: &[&str]| -> Test {
            let told = said(opened(&directory, &[artifact])?)?.marked_parts();
            assert_eq!(told.len(), 1, "{told:?}");
            for line in &told {
                assert!(line.contains(broken), "{line}");
                let (_, types) = line.split_once("Affected types: ").unwrap_or_default();
                assert!(after.iter().all(|name| types.contains(name)), "{line}");
                assert!(!gone.iter().any(|name| types.contains(name)), "{line}");
            }
            Ok(())
        };
        let below = json!({"name": "depot.Barrel", "extends": "depot.Crate", "properties": []});
        named(
            entity("depot.Barrel.entity", &below),
            &["depot.Crate", "depot.Barrel"],
            &[],
        )?;
        let mut fixed = linked("1.0.2")?;
        for form in ["/payload/objectType", &format!("{OBJECT_FORM}/object")] {
            without(found(&mut fixed, "depot.Crate.entity", form)?, "implements")?;
        }
        let fixed = fixed
            .into_iter()
            .find(|artifact| artifact.get("artifactId") == Some(&json!("depot.Crate.entity")))
            .ok_or("no crate")?;
        named(fixed, &[], &["depot.Crate", "depot.Barrel"])
    }

    fn a_link_field_without_a_value_keeps_running(kind: &str) -> Test {
        let pack = |version: &str, default: Option<&str>| -> Test<Vec<Value>> {
            let mut pack = pack(version, &[]);
            let mut field = json!({"id": "since", "type": {"kind": kind}});
            if let (Some(default), Some(field)) = (default, field.as_object_mut()) {
                let _absent = field.insert("default".to_owned(), json!(default));
            }
            found(&mut pack, "demo.Item.entity", "/payload/objectType")?["links"] = json!([
                {"id": "held", "target": "demo.Item", "properties": [field],
                 "cardinality": {"from": "many", "required": false, "to": "many"}}
            ]);
            Ok(pack)
        };
        let unfit = (kind == "integer").then_some("none");
        let refused = |directory: &tempfile::TempDir, version: &str| -> Test {
            let told = opened(directory, &pack(version, unfit)?)?.err();
            let told = told.ok_or("a new field without a value was installed")?;
            let mut codes = told.diagnostics.iter().map(|told| told.code.as_str());
            assert!(codes.any(|code| code == LINK_PROPERTY_NEEDS_DEFAULT));
            Ok(())
        };
        refused(&tempfile::tempdir()?, "1.0.0")?;
        let directory = tempfile::tempdir()?;
        let installed = pack("1.0.0", unfit)?;
        stored_as_installed(&directory, &installed)?;
        drop(said(opened(&directory, &installed)?)?);
        let other = json!({"name": "demo.Other", "properties": []});
        drop(said(opened(
            &directory,
            &[entity("demo.Other.entity", &other)],
        )?)?);
        refused(&directory, "1.0.1")?;
        drop(said(opened(&directory, &pack("1.0.2", Some("7"))?)?)?);
        Ok(())
    }

    #[test]
    fn a_store_with_a_link_field_that_nothing_fills_still_starts() -> Test {
        norn_testkit::finite::check_oracle(
            ["text", "integer"],
            a_link_field_without_a_value_keeps_running,
        )
    }

    fn a_shared_type_gains_no_marking(mut stored: Vec<Value>) -> Test {
        let directory = tempfile::tempdir()?;
        restore_db(&directory, linked_base_db()?)?;
        let mut held = BTreeSet::from(["depot.private", "depot.sealed"]);
        let marked = "/payload/propertyTypes/0/markings";
        *found(&mut stored, "depot.stamps.entity", marked)? = json!(held);
        stored_as_installed(&directory, &stored)?;
        for (at, marks) in [
            &["depot.private", "depot.sealed"][..],
            &["depot.private"],
            &["depot.private", "depot.sealed"],
            &["depot.sealed"],
            &[],
            &["depot.private"],
        ]
        .into_iter()
        .enumerate()
        {
            let changed = opened(&directory, &[stamps(&format!("1.1.{at}"), marks)])?;
            let marks = BTreeSet::from_iter(marks.iter().copied());
            assert_eq!(changed.is_err(), !marks.is_subset(&held), "{marks:?}");
            if let Err(refusal) = changed {
                let errors = refusal.diagnostics.iter();
                let errors = errors.filter(|told| told.severity == "error");
                for told in errors.clone() {
                    assert_eq!(told.code, DEFINITION_UNREADABLE);
                    assert!(told.message.contains("depot.Crate.entity"), "{told:?}");
                }
                for mark in marks.difference(&held) {
                    let named = format!("has the marking {mark}.");
                    let mut errors = errors.clone();
                    assert!(errors.any(|told| told.message.contains(&named)), "{named}");
                }
                assert!(refusal.explanation.contains(STILL_STARTS), "{refusal:?}");
            } else {
                held = marks;
            }
            let other = json!({"name": format!("depot.Note{at}"), "properties": []});
            let other = entity(&format!("depot.Note{at}.entity"), &other);
            let told = said(opened(&directory, &[other])?)?.marked_parts();
            assert_eq!(told.len(), held.len(), "{told:?}");
            for (line, mark) in told.iter().zip(&held) {
                assert!(line.contains(&format!("has the marking {mark}.")), "{line}");
            }
        }
        Ok(())
    }

    fn starts_and_hides(stated: &Stated, amount: i64) -> Test {
        let undeclared = matches!(stated, Stated::Undeclared);
        let refused_parts = if undeclared {
            &[MARKING_UNKNOWN, IFC_FLOW, DECISION_MARKED][..]
        } else {
            &[DEFINITION_UNREADABLE]
        };
        let unreadable = match stated {
            Stated::ObjectType | Stated::ObjectForm => false,
            Stated::Unnamed
            | Stated::Undeclared
            | Stated::TypedLinkField
            | Stated::SharedLinkField
            | Stated::Links(_)
            | Stated::Extends(..)
            | Stated::Law(..) => true,
            Stated::Interface(named) => *named != json!(["depot.Boxed"]),
            Stated::Link(marks) | Stated::LinkField(marks) => *marks != json!([]),
        };
        let names_the_type = |refusal: &super::Refusal| {
            let errors = refusal.diagnostics.iter();
            let codes: BTreeSet<_> = errors
                .filter(|finding| finding.severity == "error")
                .map(|finding| finding.code.as_str())
                .collect();
            refused_parts
                .first()
                .is_some_and(|code| codes.contains(code))
                && codes.iter().all(|code| refused_parts.contains(code))
        };
        let first = opened(&tempfile::tempdir()?, &stating("1.0.1", stated)?)?;
        assert_eq!(first.is_err(), unreadable, "{stated:?}");
        if let Err(refusal) = first {
            assert!(names_the_type(&refusal), "{refusal:?}");
            assert!(!refusal.explanation.contains(STILL_STARTS));
        }
        let directory = tempfile::tempdir()?;
        restore_db(&directory, linked_base_db()?)?;
        let stored = stating("1.0.1", stated)?;
        let stored_input = stored_as_admitted(&stored)?;
        stored_in(&directory, stored_input.clone())?;
        let governed = matches!(
            stated,
            Stated::Interface(_) | Stated::Extends(..) | Stated::Law(..)
        );
        for (id, startup) in [("one", &[][..]), ("two", stored.as_slice())] {
            let runtime = said(opened(&directory, startup)?)?;
            let told = runtime.marked_parts();
            let parts = if unreadable { refused_parts.len() } else { 0 };
            assert_eq!(told.len(), parts, "{told:?}");
            if startup.is_empty() {
                named_alike_in_the_base(&stored, &told)?;
            }
            let on_a_link = matches!(
                stated,
                Stated::Link(_)
                    | Stated::LinkField(_)
                    | Stated::TypedLinkField
                    | Stated::SharedLinkField
                    | Stated::Links(_)
            );
            for line in &told {
                assert_eq!(
                    line.contains("has no effect and doesn't hide the link"),
                    on_a_link,
                    "{line}"
                );
                assert!(!governed || line.contains("depot.Crate"), "{line}");
                assert_eq!(line.ends_with(KEEPS_RUNNING), undeclared, "{line}");
                assert_eq!(line.ends_with(UNREAD_KEEPS_RUNNING), !undeclared, "{line}");
            }
            let input = json!({"amount": amount, "due": "2030-01-02"});
            let (path, body) = call("clerk", id, "issue", &input, id);
            for _ in 0..2 {
                let (status, told) = asked(&runtime, "clerk", &path, &body)?;
                assert_eq!(status, 200, "{told}");
                assert!(!holds(&told, amount), "{told}");
            }
            if governed {
                let (path, body) = call("clerk", id, "arm", &json!({}), &format!("arm-{id}"));
                let (status, told) = asked(&runtime, "clerk", &path, &body)?;
                let code = told.pointer("/refusal/code").and_then(Value::as_str);
                assert_eq!(
                    (status, code),
                    (422, Some("depot.boxed.never_pending")),
                    "{told}"
                );
            }
            let path = format!("/v1/objects/depot.Crate/{id}");
            for path in ["/v1/objects/depot.Crate", &path] {
                let (status, told) = asked(&runtime, "clerk", path, &Value::Null)?;
                assert_eq!(status, 200, "{told}");
                assert!(!holds(&told, amount), "{told}");
                assert_eq!(told.to_string().contains("north"), !undeclared, "{told}");
            }
            for (role, revealed) in [("clerk", false), ("auditor", true)] {
                let body = json!({
                    "property": "amount", "purpose": "audit", "idempotencyKey": format!("{role}-{id}")
                });
                let (status, told) = asked(&runtime, role, &format!("{path}/reveal"), &body)?;
                assert_eq!(status == 200, revealed, "{told}");
                assert_eq!(holds(&told, amount), revealed, "{told}");
            }
        }
        let broken = if let Stated::Extends(owner, _) = stated {
            Some(*owner)
        } else {
            matches!(stated, Stated::Law(..)).then_some("depot.Boxed.entity")
        };
        if let Some(broken) = broken {
            other_types_still_change(stored_input, broken)?;
        }
        if matches!(stated, Stated::SharedLinkField) {
            a_shared_type_gains_no_marking(stored)?;
        }
        let changed = opened(&directory, &stating("1.0.2", stated)?)?;
        assert_eq!(changed.is_err(), unreadable, "{stated:?}");
        if let Err(refusal) = changed {
            assert!(names_the_type(&refusal), "{refusal:?}");
            assert!(refusal.explanation.contains(STILL_STARTS));
        }
        let mut dropped = stating("1.0.3", &Stated::ObjectForm)?;
        let amount = format!("{OBJECT_FORM}/object/properties/amount");
        without(
            found(&mut dropped, "depot.Crate.entity", &amount)?,
            "markings",
        )?;
        let dropped = opened(&directory, &dropped)?;
        let guessed = matches!(stated, Stated::Interface(named)
            if named.as_array().is_none_or(|names| !names.iter().all(Value::is_string)));
        if guessed {
            let told = said(dropped)?.marked_parts();
            assert!(
                told.iter().any(|line| {
                    line.contains("depot.Crate.amount") && line.contains("depot.private")
                }),
                "{told:?}"
            );
        } else {
            let refused = dropped.err().ok_or("the marking was dropped")?;
            assert_eq!(refused.code, "defs.migration_refused", "{refused:?}");
        }
        let corrected = said(opened(&directory, &linked("1.0.4")?)?)?.marked_parts();
        let changes = usize::from(guessed || undeclared);
        assert_eq!(corrected.len(), changes, "{corrected:?}");
        assert_eq!(
            said(opened(&directory, &[])?)?.marked_parts(),
            [""; 0],
            "the corrected definitions are not final"
        );
        Ok(())
    }

    fn installs_only_through_the_list(from: usize, number: u16) -> Test {
        let directory = tempfile::tempdir()?;
        let good = pack("1.0.0", &[rule("item", "demo.Item")]);
        let runtime = said(open_at(&directory.path().join("cell.db"), &good)?)?;
        let owner = LocalActor::owner("owner").attested();
        let note = format!("demo.Note{number}");
        let added = [entity(
            &format!("{note}.entity"),
            &json!({"name": note, "properties": [{"id": "label", "type": {"kind": "text"}}]}),
        )];
        let count = ROUTE_TABLE.len();
        let again = ROUTE_TABLE
            .iter()
            .filter(|route| route.template == crate::cell_definitions::APPLY_PATH);
        let mut installed = false;
        for route in ROUTE_TABLE
            .iter()
            .cycle()
            .skip(from)
            .take(count)
            .chain(again)
        {
            let path = route
                .template
                .split('{')
                .enumerate()
                .map(|(at, part)| match part.split_once('}') {
                    Some((_, rest)) if at > 0 => format!("demo.Item{rest}"),
                    _ => part.to_owned(),
                })
                .collect::<String>();
            let version = said(runtime.active_definitions_version())?;
            let (installs, position) = (runtime.installs(), runtime.position());
            let _answer = runtime.dispatch(
                &HttpRequest {
                    method: route.method.to_owned(),
                    path: path.clone(),
                    query: "orgId=org_demo&environmentId=dev".to_owned(),
                    headers: BTreeMap::new(),
                    body: json!({"artifacts": added, "expectedVersion": version}).to_string(),
                },
                Some(&owner),
            );
            let counted = runtime.installs() != installs;
            let changed = said(runtime.active_definitions_version())? != version;
            assert_eq!(counted, changed, "{path}");
            assert_eq!(
                counted,
                path == crate::cell_definitions::APPLY_PATH && !installed,
                "{path}"
            );
            assert!(
                !counted || installing(route.method, &path).is_some(),
                "{path}"
            );
            assert!(
                route.effect != RouteEffect::Reads || runtime.position() == position,
                "{path} is listed as a read and saved something"
            );
            installed |= counted;
        }
        Ok(())
    }

    #[hegel::test(crate::hegel_cases(4))]
    fn only_a_listed_request_installs_definitions(tc: hegel::TestCase) {
        let from = tc.draw(crate::ints(0, ROUTE_TABLE.len().saturating_sub(1)));
        let number = tc.draw(crate::ints(0_u16, 999));
        assert_eq!(
            installs_only_through_the_list(from, number).map_err(|error| error.to_string()),
            Ok(())
        );
    }

    #[hegel::test(crate::hegel_cases(16))]
    fn an_installed_pack_starts_and_a_change_is_checked_in_full(tc: hegel::TestCase) {
        let marked: [bool; 4] = std::array::from_fn(|_| tc.draw(hegel::generators::booleans()));
        let [view, ..] = marked;
        let copies: &[bool] = if view { &[false, true] } else { &[false] };
        for copied in copies {
            assert_eq!(
                starts_and_refuses(marked, *copied).map_err(|error| error.to_string()),
                Ok(())
            );
        }
    }

    #[hegel::test(crate::hegel_cases(2))]
    fn an_installed_pack_starts_with_a_marking_wherever_it_is_stated(tc: hegel::TestCase) {
        let amount = tc.draw(
            hegel::generators::integers::<i64>()
                .min_value(700)
                .max_value(999),
        );
        for stated in [
            Stated::ObjectType,
            Stated::ObjectForm,
            Stated::Unnamed,
            Stated::Undeclared,
            Stated::Interface(json!(["depot.Boxed"])),
            Stated::Interface(json!("depot.Boxed")),
            Stated::Interface(json!({"first": "depot.Boxed"})),
            Stated::Interface(json!([["depot.Boxed"], 1])),
            Stated::Interface(json!({"depot.Boxed": true})),
            Stated::Interface(json!(["depot.Boxed", "depot.Nowhere"])),
            Stated::Interface(json!(["depot.Boxed", "depot.Mandate"])),
            Stated::Extends("depot.Boxed.entity", "depot.Nowhere"),
            Stated::Extends("depot.Boxed.entity", "depot.Boxed"),
            Stated::Extends("depot.Filed.entity", "depot.Nowhere"),
            Stated::Extends("depot.Filed.entity", "depot.Filed"),
            Stated::Law("/rule/ruleId", "other"),
            Stated::Law("/rule/slice/0/objectType", "depot.Crate"),
            Stated::Law("/rule/slice/0/name", "crate"),
            Stated::Link(json!([])),
            Stated::Link(json!(["depot.private"])),
            Stated::Link(json!("depot.private")),
            Stated::LinkField(json!([])),
            Stated::LinkField(json!(["depot.private"])),
            Stated::TypedLinkField,
            Stated::SharedLinkField,
            Stated::Links(json!([
                {"id": "held", "target": "depot.Mandate", "markings": ["depot.private"]}
            ])),
            Stated::Links(json!({"held": [{"markings": ["depot.private"]}]})),
        ] {
            assert_eq!(
                starts_and_hides(&stated, amount).map_err(|error| error.to_string()),
                Ok(()),
                "{stated:?}"
            );
        }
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
