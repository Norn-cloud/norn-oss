//! Retained definitions from the project's sources (DEV-DEFINITIONS-1).
//!
//! An approval (`Norn.approval`, or a `{ kind, id, payload }` JSON document
//! in a source directory) is not an artifact of the definition set: the cell
//! retains it beside the set. On a hosted cell a pack's approvals ride its
//! `:apply`: admitted against the candidate set's actions, restated, signed
//! and installed with the set in one transaction. The dev host commits the
//! sources' approvals exactly that way, in process, as the manifest's actor
//! (DEV-ONE-AUTHORITY-1: still no network route installs): the same
//! admission, the same restatement, the same sign-off check. The developer
//! signs by saving the source; the recorded sign-off names them.
//!
//! - DEV-DEFINITIONS-ATOMIC-1: the set, every changed
//!   approval, every retirement and the action policy are committed in one
//!   step under the serving write lock: one store transaction, one
//!   definitions version, and the policy recompiled before any call is
//!   served again. A refused approval publishes nothing: the set stays, the
//!   active gates stay, and the new action is not installed.
//! - A definition whose payload equals the installed one appends nothing.
//! - A changed one appends the next revision of its id.
//! - An approval the sources no longer declare retires in the same commit,
//!   so a renamed approval takes over its action with no ungated window.
//! - A declaration that is not `{ kind, id, payload }`, or an id declared
//!   twice, refuses before the cell is asked anything.
//!
//! DEV-READ-DEFINITIONS-1: a question or dashboard (`{ kind, id, payload }`
//! JSON in a source directory) changes what the cell answers, never what it
//! does, so it does not ride the set: once a revision is serving, the dev host
//! installs each changed one in process, as the manifest's actor, through the
//! same admission, restatement and sign-off as `POST /v1/definitions:install`
//! (still no network route installs), and retires each one the sources no
//! longer declare. If the cell refuses one, the refusal is reported and the
//! existing definition stays in place.
use std::collections::BTreeSet;

use norn_api::cell_definitions::source_approvals;
use norn_api::definition_routes::{
    AdmitDefinitionRequest, DefinitionKinds, GetDefinitionQuery, InstallDefinitionRequest,
    ListDefinitionsQuery, MAX_LIST_LIMIT, RetireDefinitionRequest, SignoffRequest,
    admit_definition, get_definition, install_definition, list_definitions, retire_definition,
};
use norn_api::host::DevHost;
use norn_api::question_routes::AdHocQuestions;
use norn_api::refusal::Refusal;
use norn_api::scope::ScopeQuery;
use norn_cell::InstalledDefinitionSet;
use norn_cell::engine::SqlEngine;
use norn_cell::retained::{RetainedDefinitionChange, RetainedLifecycle};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::admit::Admitted;
use super::policy::{self, DevActions};

/// The retained kinds a project's sources may declare.
pub(crate) const SOURCE_KINDS: [&str; 3] = ["approval", "question", "dashboard"];

/// The source kinds installed after the set, not with it
/// (DEV-READ-DEFINITIONS-1), in install order.
pub(crate) const READ_KINDS: [&str; 2] = ["question", "dashboard"];

/// The approval revisions to commit with a set, and the events that report
/// them once committed.
#[derive(Debug, Default)]
pub(crate) struct Prepared {
    pub(crate) riding: Vec<RetainedDefinitionChange>,
    pub(crate) events: Vec<Value>,
}

/// Why nothing was published: the phase and its diagnostics.
#[derive(Debug)]
pub(crate) struct Rejected {
    pub(crate) phase: &'static str,
    pub(crate) diagnostics: Vec<Value>,
}

/// What one commit did.
#[derive(Debug)]
pub(crate) enum Committed {
    /// The set and every approval were already active: nothing was written.
    Unchanged,
    /// One new revision: the installed set and the approval events.
    Installed(Box<InstalledDefinitionSet>, Vec<Value>),
}

fn finding(id: &str, code: &str, message: impl Into<String>) -> Value {
    json!({ "code": code, "severity": "error", "message": message.into(), "definitionId": id })
}

fn from_refusal(id: &str, refusal: &Refusal) -> Vec<Value> {
    if refusal.diagnostics.is_empty() {
        return vec![finding(id, &refusal.code, &refusal.explanation)];
    }
    refusal
        .diagnostics
        .iter()
        .filter_map(|diagnostic| serde_json::to_value(diagnostic).ok())
        .map(|mut diagnostic| {
            if let Some(object) = diagnostic.as_object_mut() {
                object.insert("definitionId".to_owned(), json!(id));
            }
            diagnostic
        })
        .collect()
}

/// One declared definition `{ kind, id, payload }`, as `(kind, id, payload)`.
fn declared(value: &Value) -> Result<(String, String, Box<RawValue>), Value> {
    let id = value.get("id").and_then(Value::as_str).unwrap_or_default();
    let kind = value.get("kind").and_then(Value::as_str);
    let payload = value.get("payload").filter(|payload| payload.is_object());
    match (kind, payload) {
        (Some(kind), Some(payload)) if SOURCE_KINDS.contains(&kind) && !id.is_empty() => {
            let raw = RawValue::from_string(payload.to_string())
                .map_err(|error| finding(id, "norn.dev.definition_shape", error.to_string()))?;
            Ok((kind.to_owned(), id.to_owned(), raw))
        }
        (Some(kind), Some(_)) if !SOURCE_KINDS.contains(&kind) => Err(finding(
            id,
            "norn.dev.definition_kind",
            format!(
                "a source declares a {kind:?} definition; sources declare {}",
                SOURCE_KINDS.join(", ")
            ),
        )),
        _ => Err(finding(
            id,
            "norn.dev.definition_shape",
            "a source definition is { kind, id, payload }",
        )),
    }
}

/// One declared definition: its kind, id and payload.
type Declared = (String, String, Box<RawValue>);

/// Every declared definition, or the findings of the malformed and the
/// duplicated ones.
fn declarations(definitions: &[Value]) -> Result<Vec<Declared>, Vec<Value>> {
    let mut refused = Vec::new();
    let mut seen = BTreeSet::new();
    let mut declarations: Vec<Declared> = Vec::new();
    for value in definitions {
        match declared(value) {
            Ok((_, id, _)) if !seen.insert(id.clone()) => {
                refused.push(finding(
                    &id,
                    "norn.dev.definition_duplicate",
                    format!("{id} is declared more than once"),
                ));
            }
            Ok(declaration) => declarations.push(declaration),
            Err(finding) => refused.push(finding),
        }
    }
    if refused.is_empty() {
        Ok(declarations)
    } else {
        Err(refused)
    }
}

/// What a read-definition sync did: the revisions it appended (as
/// `definition` events) and the findings of the definitions the cell refused.
#[derive(Debug, Default)]
pub(crate) struct Synced {
    pub(crate) events: Vec<Value>,
    pub(crate) refused: Vec<Value>,
}

/// DEV-READ-DEFINITIONS-1: install each declared question and dashboard that
/// differs from its active revision, then retire each active one of those
/// kinds the sources no longer declare, as `actor`, over the serving `host`.
pub(crate) fn sync_reads<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    kinds: &DefinitionKinds,
    questions: Option<&dyn AdHocQuestions<E>>,
    definitions: &[Value],
    now_ms: u64,
) -> Synced {
    let mut synced = Synced::default();
    let declared = match declarations(definitions) {
        Ok(declared) => declared,
        Err(refused) => {
            synced.refused = refused;
            return synced;
        }
    };
    let reads = Reads {
        host,
        actor,
        kinds,
        questions,
        now_ms,
        scope: ScopeQuery {
            org_id: Some(host.scope().org_id.clone()),
            environment_id: Some(host.scope().environment_id.clone()),
        },
    };
    for kind in READ_KINDS {
        for (_, id, payload) in declared.iter().filter(|(declared, _, _)| declared == kind) {
            reads.install(&mut synced, kind, id, payload);
        }
    }
    for kind in READ_KINDS.iter().rev() {
        reads.retire_undeclared(&mut synced, kind, &declared);
    }
    synced
}

/// The serving host and the actor a read-definition sync installs as.
struct Reads<'a, E: SqlEngine> {
    host: &'a DevHost<E>,
    actor: &'a str,
    kinds: &'a DefinitionKinds,
    questions: Option<&'a dyn AdHocQuestions<E>>,
    now_ms: u64,
    scope: ScopeQuery,
}

fn definition_event(kind: &str, id: &str, version: u64, lifecycle: &str) -> Value {
    json!({ "event": "definition", "kind": kind, "id": id, "version": version, "lifecycle": lifecycle })
}

impl<E: SqlEngine> Reads<'_, E> {
    /// Install `payload` as `id` unless its active revision already is it.
    fn install(&self, synced: &mut Synced, kind: &str, id: &str, payload: &RawValue) {
        let read = GetDefinitionQuery {
            org_id: self.scope.org_id.clone(),
            environment_id: self.scope.environment_id.clone(),
            version: None,
        };
        let current = match get_definition(
            self.host,
            &read,
            Some(self.actor),
            self.kinds,
            self.questions,
            id,
        ) {
            Ok(current) => Some(current),
            Err(refusal) if refusal.code == norn_api::definition_routes::codes::NOT_FOUND => None,
            Err(refusal) => {
                synced.refused.extend(from_refusal(id, &refusal));
                return;
            }
        };
        if let Some(current) = &current {
            if current.kind != kind {
                synced.refused.push(finding(
                    id,
                    "norn.dev.definition_kind",
                    format!("{id} is already a {} definition", current.kind),
                ));
                return;
            }
            let same = serde_json::from_str::<Value>(current.payload.get()).ok()
                == serde_json::from_str::<Value>(payload.get()).ok();
            if current.lifecycle == "active" && same {
                return;
            }
        }
        let request = AdmitDefinitionRequest {
            kind: kind.to_owned(),
            id: id.to_owned(),
            payload: payload.to_owned(),
        };
        let admitted = match admit_definition(
            self.host,
            &self.scope,
            Some(self.actor),
            self.kinds,
            self.questions,
            &request,
        ) {
            Ok(admitted) if admitted.admitted => admitted,
            Ok(admitted) => {
                synced
                    .refused
                    .extend(admitted.diagnostics.iter().filter_map(|diagnostic| {
                        let mut value = serde_json::to_value(diagnostic).ok()?;
                        value
                            .as_object_mut()?
                            .insert("definitionId".to_owned(), json!(id));
                        Some(value)
                    }));
                return;
            }
            Err(refusal) => {
                synced.refused.extend(from_refusal(id, &refusal));
                return;
            }
        };
        let install = InstallDefinitionRequest {
            kind: kind.to_owned(),
            id: id.to_owned(),
            payload: payload.to_owned(),
            expected_version: current.as_ref().map(|current| current.version),
            signoff: admitted
                .restatement_sha256
                .map(|restatement_sha256| SignoffRequest { restatement_sha256 }),
        };
        match install_definition(
            self.host,
            &self.scope,
            Some(self.actor),
            self.kinds,
            self.questions,
            &install,
            self.now_ms,
        ) {
            Ok(installed) => {
                synced
                    .events
                    .push(definition_event(kind, id, installed.version, "active"));
            }
            Err(refusal) => synced.refused.extend(from_refusal(id, &refusal)),
        }
    }

    /// Retire every active `kind` definition `declared` does not name.
    fn retire_undeclared(&self, synced: &mut Synced, kind: &str, declared: &[Declared]) {
        let mut cursor = None;
        loop {
            let query = ListDefinitionsQuery {
                org_id: self.scope.org_id.clone(),
                environment_id: self.scope.environment_id.clone(),
                kind: Some(kind.to_owned()),
                include: None,
                limit: Some(MAX_LIST_LIMIT),
                cursor: cursor.take(),
                uses: None,
            };
            let page = match list_definitions(self.host, &query, Some(self.actor)) {
                Ok(page) => page,
                Err(refusal) => {
                    synced.refused.extend(from_refusal(kind, &refusal));
                    return;
                }
            };
            for summary in page.items.iter().filter(|summary| {
                summary.lifecycle == "active"
                    && !declared.iter().any(|(_, id, _)| *id == summary.id)
            }) {
                let request = RetireDefinitionRequest {
                    expected_version: summary.version,
                };
                match retire_definition(
                    self.host,
                    &self.scope,
                    Some(self.actor),
                    self.questions,
                    &summary.id,
                    &request,
                    self.now_ms,
                ) {
                    Ok(retired) => {
                        synced.events.push(definition_event(
                            kind,
                            &summary.id,
                            retired.version,
                            "retired",
                        ));
                    }
                    Err(refusal) => synced.refused.extend(from_refusal(&summary.id, &refusal)),
                }
            }
            match page.cursor {
                Some(next) => cursor = Some(next),
                None => return,
            }
        }
    }
}

/// Parse `definitions` and admit, restate and sign each approval against
/// `canonical_set` (the candidate set), with the retirement of every active
/// approval the sources no longer declare. Writes nothing.
pub(crate) fn prepare<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    kinds: &DefinitionKinds,
    definitions: &[Value],
    canonical_set: &str,
    now_ms: u64,
) -> Result<Prepared, Vec<Value>> {
    let declarations: Vec<(String, Box<RawValue>)> = declarations(definitions)?
        .into_iter()
        .filter(|(kind, _, _)| kind == "approval")
        .map(|(_, id, payload)| (id, payload))
        .collect();
    let approvals = source_approvals(host, actor, kinds, canonical_set, &declarations, now_ms)
        .map_err(|refused| from_refusal(&refused.0, &refused.1))?;
    let mut prepared = Prepared::default();
    for approval in approvals {
        let definition = &approval.change.definition;
        let lifecycle = match definition.lifecycle {
            RetainedLifecycle::Active => "active",
            RetainedLifecycle::Retired => "retired",
        };
        let mut event = json!({
            "event": "definition", "kind": definition.kind, "id": definition.id,
            "version": definition.revision, "lifecycle": lifecycle,
        });
        if let (Some(restatement), Some(object)) = (approval.restatement, event.as_object_mut()) {
            object.insert("restatement".to_owned(), json!(restatement));
        }
        prepared.events.push(event);
        prepared.riding.push(approval.change);
    }
    Ok(prepared)
}

/// DEV-DEFINITIONS-ATOMIC-1: commit `admitted` over the active revision
/// `expected` with the sources' approvals, in one install, then recompile
/// `actions` from the new revision. The caller holds the serving write lock
/// across this call, so no call is served between the install and the
/// policy. Any refusal writes nothing and leaves the policy as it was.
#[allow(
    clippy::too_many_arguments,
    reason = "the one commit takes the host, the actor's kinds, the set and the policy slot"
)]
pub(crate) fn commit<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    kinds: &DefinitionKinds,
    definitions: &[Value],
    admitted: Admitted,
    active: &InstalledDefinitionSet,
    actions: &DevActions,
    now_ms: u64,
) -> Result<Committed, Rejected> {
    let prepared = prepare(
        host,
        actor,
        kinds,
        definitions,
        &admitted.input.canonical_set,
        now_ms,
    )
    .map_err(|diagnostics| Rejected {
        phase: "definitions",
        diagnostics,
    })?;
    let keeps_model = host.serving().is_ok_and(|stored| {
        !norn_api::action_admission::gains_function_commands(stored, &admitted.model)
    });
    if active.canonical_set == admitted.input.canonical_set
        && prepared.riding.is_empty()
        && keeps_model
    {
        return Ok(Committed::Unchanged);
    }
    let installed = host
        .install_definitions_riding(
            admitted.model,
            admitted.input,
            Some(active.version),
            &prepared.riding,
        )
        .map_err(|refusal| Rejected {
            phase: "install",
            diagnostics: vec![serde_json::to_value(&refusal).unwrap_or(Value::Null)],
        })?;
    let _ungoverned = policy::install_actions(actions, &installed.canonical_set, host.scope());
    Ok(Committed::Installed(Box::new(installed), prepared.events))
}
