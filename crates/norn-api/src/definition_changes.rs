use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::promotion::{
    CHANGE_CLOSED, Change, Decision, Findings, Installer, Landed, NEEDS_APPROVAL,
    NEEDS_FRESH_REVIEW, NOT_INDEPENDENT, Review, Rule, Subject, Terms, UNKNOWN_CHANGE,
};
use norn_cell::store::DefinitionSnapshot;
use norn_cell::{CellError, HostReader, LedgerHead};
use norn_ir::ArtifactEnvelope;
use norn_kernel::authz::ActorKind;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    HttpRequest, HttpResponse,
    authz::{AccessRequest, Operation, read_denied},
    cell_definitions::{
        DefinitionsApplied, DefinitionsPlan, InstallFor, Mode, busy, review_definitions,
    },
    fork_plan::Mentions,
    kernel_set,
    policy::{LocalActor, with_actor},
    refusal::Refusal,
    runtime::CellRuntime,
    scope::ScopeQuery,
};

#[doc = "`pub const PROPOSE_PATH: &str`"]
pub const PROPOSE_PATH: &str = "/v1/cell/definitions:propose";
#[doc = "`pub const APPROVE_PATH: &str`"]
pub const APPROVE_PATH: &str = "/v1/cell/definitions:approve";
#[doc = "`pub const ABORT_PATH: &str`"]
pub const ABORT_PATH: &str = "/v1/cell/definitions:abort";
#[doc = "`pub const CHANGE_PATH: &str`"]
pub const CHANGE_PATH: &str = "/v1/cell/definitions:change";

const TAKEN: &str = "defs.operation_taken";
const LONGEST_OPERATION: usize = 128;
const WITHOUT_RECORDS: [&str; 6] = ["action", "view", "policy", "goal", "pack", "agent"];

#[derive(Debug, Clone, PartialEq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct DefinitionsProposal`"]
pub struct DefinitionsProposal {
    #[doc = "`pub operation: String`"]
    pub operation: String,
    #[doc = "`pub world: Option<String>`"]
    pub world: Option<String>,
    #[schema(required = false, schema_with = crate::cell_definitions::submitted_artifacts_schema)]
    #[doc = "`pub artifacts: Option<Vec<Value>>`"]
    pub artifacts: Option<Vec<Value>>,
    #[doc = "`pub one_person_is_enough: Option<bool>`"]
    pub one_person_is_enough: Option<bool>,
    #[serde(default)]
    #[schema(value_type = Vec<String>)]
    #[doc = "`pub approved_law_changes: BTreeSet<String>`"]
    pub approved_law_changes: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct DefinitionsOperation`"]
pub struct DefinitionsOperation {
    #[doc = "`pub operation: String`"]
    pub operation: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct CellHead`"]
pub struct CellHead {
    #[doc = "`pub seq: u64`"]
    pub seq: u64,
    #[doc = "`pub hash: String`"]
    pub hash: String,
    #[doc = "`pub commits: u64`"]
    pub commits: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct ReviewedTerms`"]
pub struct ReviewedTerms {
    #[doc = "`pub reviewed_inputs_digest: String`"]
    pub reviewed_inputs_digest: String,
    #[doc = "`pub diff_digest: String`"]
    pub diff_digest: String,
    #[doc = "`pub expected_main_head: CellHead`"]
    pub expected_main_head: CellHead,
    #[doc = "`pub frozen_fork_head: Option<CellHead>`"]
    pub frozen_fork_head: Option<CellHead>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct DefinitionsApproval`"]
pub struct DefinitionsApproval {
    #[doc = "`pub operation: String`"]
    pub operation: String,
    #[doc = "`pub terms: ReviewedTerms`"]
    pub terms: ReviewedTerms,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct DefinitionsInstalled`"]
pub struct DefinitionsInstalled {
    #[doc = "`pub definitions_version: u64`"]
    pub definitions_version: u64,
    #[doc = "`pub commit_seq: u64`"]
    pub commit_seq: u64,
    #[doc = "`pub receipt_sha256: String`"]
    pub receipt_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct DefinitionsChangeState`"]
pub struct DefinitionsChangeState {
    #[doc = "`pub format: String`"]
    pub format: String,
    #[doc = "`pub operation: String`"]
    pub operation: String,
    #[doc = "`pub world: Option<String>`"]
    pub world: Option<String>,
    #[schema(value_type = String)]
    #[doc = "`pub decision: Decision`"]
    pub decision: Decision,
    #[doc = "`pub proposed_by: String`"]
    pub proposed_by: String,
    #[doc = "`pub proposed_at_ms: u64`"]
    pub proposed_at_ms: u64,
    #[doc = "`pub approved_by: Option<String>`"]
    pub approved_by: Option<String>,
    #[schema(value_type = String)]
    #[doc = "`pub rule: Rule`"]
    pub rule: Rule,
    #[doc = "`pub terms: Option<ReviewedTerms>`"]
    pub terms: Option<ReviewedTerms>,
    #[schema(value_type = Vec<String>)]
    #[doc = "`pub changed_by: BTreeSet<String>`"]
    pub changed_by: BTreeSet<String>,
    #[schema(value_type = Option<DefinitionsChangePlan>)]
    #[doc = "`pub plan: Option<Value>`"]
    pub plan: Option<Value>,
    #[doc = "`pub installed: Option<DefinitionsInstalled>`"]
    pub installed: Option<DefinitionsInstalled>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub enum ApprovalRuleKind`"]
pub enum ApprovalRuleKind {
    #[doc = "`Approvals`"]
    Approvals,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct ApprovalRulePlan`"]
pub struct ApprovalRulePlan {
    #[doc = "`pub kind: ApprovalRuleKind`"]
    pub kind: ApprovalRuleKind,
    #[doc = "`pub one_person_is_enough: bool`"]
    pub one_person_is_enough: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(untagged)]
#[doc = "`pub enum DefinitionsChangePlan`"]
pub enum DefinitionsChangePlan {
    #[doc = "`Definitions(Box<DefinitionsPlan>)`"]
    Definitions(Box<DefinitionsPlan>),
    #[doc = "`ApprovalRule(ApprovalRulePlan)`"]
    ApprovalRule(ApprovalRulePlan),
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(untagged)]
#[doc = "`pub enum DefinitionsApplyAnswer`"]
pub enum DefinitionsApplyAnswer {
    #[doc = "`Applied(DefinitionsApplied)`"]
    Applied(DefinitionsApplied),
    #[doc = "`Change(DefinitionsChangeState)`"]
    Change(DefinitionsChangeState),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc = "`pub struct DefinitionsApplyRequest`"]
pub struct DefinitionsApplyRequest;

impl utoipa::PartialSchema for DefinitionsApplyRequest {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        utoipa::openapi::schema::OneOfBuilder::new()
            .item(utoipa::openapi::Ref::from_schema_name(
                "DefinitionsChangeRequest",
            ))
            .item(utoipa::openapi::Ref::from_schema_name(
                "DefinitionsOperation",
            ))
            .description(Some(
                "The definitions to install, or the operation of a proposed change to install.",
            ))
            .into()
    }
}

impl ToSchema for DefinitionsApplyRequest {}

impl From<Landed> for DefinitionsInstalled {
    fn from(landed: Landed) -> Self {
        Self {
            definitions_version: landed.definitions_version,
            commit_seq: landed.commit_seq,
            receipt_sha256: landed.receipt_sha256,
        }
    }
}

impl From<&LedgerHead> for CellHead {
    fn from(head: &LedgerHead) -> Self {
        Self {
            seq: head.seq,
            hash: head.hash.clone(),
            commits: head.commits,
        }
    }
}

impl From<CellHead> for LedgerHead {
    fn from(head: CellHead) -> Self {
        Self {
            seq: head.seq,
            hash: head.hash,
            commits: head.commits,
        }
    }
}

impl From<Terms> for ReviewedTerms {
    fn from(terms: Terms) -> Self {
        Self {
            reviewed_inputs_digest: terms.reviewed_inputs_digest,
            diff_digest: terms.diff_digest,
            expected_main_head: (&terms.expected_main_head).into(),
            frozen_fork_head: terms.frozen_fork_head.as_ref().map(CellHead::from),
        }
    }
}

impl From<ReviewedTerms> for Terms {
    fn from(terms: ReviewedTerms) -> Self {
        Self {
            reviewed_inputs_digest: terms.reviewed_inputs_digest,
            diff_digest: terms.diff_digest,
            expected_main_head: terms.expected_main_head.into(),
            frozen_fork_head: terms.frozen_fork_head.map(LedgerHead::from),
        }
    }
}

fn state_of(change: &Change, plan: Option<Value>) -> DefinitionsChangeState {
    let review = change.review.as_ref();
    DefinitionsChangeState {
        format: "norn/definition-change@1".to_owned(),
        operation: change.operation.clone(),
        world: change.world().map(str::to_owned),
        decision: change.decision,
        proposed_by: change.proposer.clone(),
        proposed_at_ms: change.proposed_at_ms,
        approved_by: change
            .approval
            .as_ref()
            .map(|approval| approval.person.clone()),
        rule: review
            .map(|review| review.rule)
            .filter(|_now| change.proposed_under != Rule::Second)
            .unwrap_or(change.proposed_under),
        terms: review.map(|review| review.terms().into()),
        changed_by: review.map_or_else(BTreeSet::new, |review| review.installers.clone()),
        plan,
        installed: change.landed.clone().map(DefinitionsInstalled::from),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct FrozenFork`"]
pub struct FrozenFork {
    #[doc = "`pub operation: String`"]
    pub operation: String,
    #[doc = "`pub head: LedgerHead`"]
    pub head: LedgerHead,
    #[doc = "`pub base: LedgerHead`"]
    pub base: LedgerHead,
    #[doc = "`pub canonical_set: String`"]
    pub canonical_set: String,
    #[doc = "`pub installers: BTreeSet<String>`"]
    pub installers: BTreeSet<String>,
}

fn read<'a, T: Deserialize<'a>>(body: &'a str) -> Result<T, Refusal> {
    serde_json::from_str(body).map_err(|error| {
        Refusal::invalid(format!(
            "the request body is not a change of definitions: {error}"
        ))
    })
}

fn named(operation: &str) -> Result<(), Refusal> {
    let plain = |letter: u8| letter.is_ascii_alphanumeric() || b"-_.:".contains(&letter);
    if (1..=LONGEST_OPERATION).contains(&operation.len()) && operation.bytes().all(plain) {
        Ok(())
    } else {
        Err(Refusal::invalid(
            "operation is 1 to 128 letters, digits, '-', '_', '.' or ':'",
        ))
    }
}

pub(crate) fn told(error: &CellError) -> Refusal {
    let conflict = |code: &str, message: &str, then: &str| {
        Refusal::new(StatusCode::CONFLICT, code, message, then)
    };
    let code = if let CellError::ComputeRefused(code) = error {
        *code
    } else if matches!(error, CellError::IdempotencyConflict(_)) {
        TAKEN
    } else {
        return Refusal::from_cell_error(error);
    };
    match code {
        NEEDS_APPROVAL => conflict(
            NEEDS_APPROVAL,
            "a second person must approve this change",
            "propose the change with definitions:propose, let another person who may change definitions approve it, then apply it by its operation",
        ),
        NEEDS_FRESH_REVIEW => conflict(
            NEEDS_FRESH_REVIEW,
            "what was reviewed has changed",
            "nothing was written; propose the same operation again, review the new plan and approve it again",
        ),
        NOT_INDEPENDENT => conflict(
            NOT_INDEPENDENT,
            "this person may not approve this change",
            "the approver is another person than the proposer and everyone who changed the definitions in the fork, and was known to this cell as someone who may change definitions before the change was proposed; a change made with a shared token has no known author, so nobody can approve it",
        ),
        CHANGE_CLOSED => conflict(
            CHANGE_CLOSED,
            "this change is already decided",
            "propose a new operation",
        ),
        UNKNOWN_CHANGE => conflict(
            UNKNOWN_CHANGE,
            "no such change was proposed",
            "propose it first",
        ),
        TAKEN => conflict(
            TAKEN,
            "another change is open under this operation or for this fork",
            "finish or abort the open change, or use a new operation",
        ),
        _ => Refusal::from_cell_error(error),
    }
}

pub(crate) fn operation_named(body: &str) -> Option<String> {
    serde_json::from_str::<DefinitionsOperation>(body)
        .ok()
        .map(|named| named.operation)
}

pub(crate) fn person(actor: &LocalActor) -> String {
    if !actor.verified || actor.is_legacy_static_key() {
        return norn_cell::promotion::unproven(&actor.user_id);
    }
    match &actor.responsible {
        Some(responsible) => responsible.clone(),
        None if actor.actor_kind == ActorKind::User => actor.user_id.clone(),
        None => norn_cell::promotion::unproven(&actor.user_id),
    }
}

fn human(actor: &LocalActor) -> bool {
    actor.verified
        && actor.is_valid()
        && actor.actor_kind == ActorKind::User
        && !actor.is_legacy_static_key()
}

fn by_id(set: &[ArtifactEnvelope]) -> BTreeMap<&str, &ArtifactEnvelope> {
    set.iter()
        .map(|artifact| (artifact.artifact_id.as_str(), artifact))
        .collect()
}

pub(crate) fn set_at<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    active: u64,
    base: &LedgerHead,
) -> Result<Vec<ArtifactEnvelope>, Refusal> {
    if !reader.holds_receipt(base).map_err(Refusal::host)? {
        return Err(crate::fork_gate::not_permitted());
    }
    for version in (1..=active).rev() {
        let set = reader
            .installed_definitions(Some(version))
            .map_err(Refusal::host)?;
        if let Some(set) = set.filter(|set| set.commit_seq <= base.commits) {
            return kernel_set::retained_artifacts(&set.canonical_set).map_err(Refusal::host);
        }
    }
    Err(crate::fork_gate::not_permitted())
}

pub(crate) fn promoted(
    base: &[ArtifactEnvelope],
    fork: &[ArtifactEnvelope],
    main: &[ArtifactEnvelope],
) -> Result<Vec<Value>, Refusal> {
    let (base, main) = (by_id(base), by_id(main));
    let (mut changed, mut moved) = (Vec::new(), Vec::new());
    for artifact in fork {
        let id = artifact.artifact_id.as_str();
        let now = main.get(id).copied();
        if base.get(id).copied() == Some(artifact) || now == Some(artifact) {
            continue;
        }
        if now == base.get(id).copied() {
            changed.push(serde_json::to_value(artifact).map_err(Refusal::host)?);
        } else {
            moved.push(id);
        }
    }
    if !moved.is_empty() {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "fork.conflict",
            "main changed the same definitions since the fork was made",
            format!(
                "make a new fork from main and change these there: {}",
                moved.join(", ")
            ),
        ));
    }
    if changed.is_empty() {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "defs.nothing_to_change",
            "the fork's definitions are already in main",
            "change the definitions in the fork first",
        ));
    }
    Ok(changed)
}

struct Found {
    submission: Option<String>,
    plan: Value,
    findings: Findings,
}

impl<E: SqlEngine> CellRuntime<E> {
    fn may_propose<'a>(
        &self,
        scope: &ScopeQuery,
        actor: Option<&'a LocalActor>,
    ) -> Result<&'a LocalActor, Refusal> {
        let actor = actor
            .filter(|actor| actor.is_valid())
            .ok_or_else(read_denied)?;
        self.may_change_definitions(scope, Some(actor))?;
        let admitted = with_actor(Some(actor), || self.host().cell())?;
        if admitted.owner().fork_pin().is_some() {
            return Err(Refusal::from_cell_error(&CellError::WorldPerformForbidden));
        }
        Ok(actor)
    }

    fn change_named(&self, operation: &str) -> Result<Change, Refusal> {
        self.host()
            .cell()?
            .owner()
            .change(operation)
            .map_err(|error| told(&error))?
            .ok_or_else(|| told(&CellError::ComputeRefused(UNKNOWN_CHANGE)))
    }

    #[doc = "`pub fn note_definer(&self, actor: Option<&LocalActor>) -> Result<(), Refusal>`\n\n# Errors\n\n`Result<(), Refusal>`"]
    pub fn note_definer(&self, actor: Option<&LocalActor>) -> Result<(), Refusal> {
        let Some(actor) = actor.filter(|actor| human(actor)) else {
            return Ok(());
        };
        let mut known = self.definers.lock().map_err(Refusal::host)?;
        if known.contains(&actor.user_id) {
            return Ok(());
        }
        let request = AccessRequest {
            scope: self.scope(),
            actor: Some(&actor.user_id),
            operation: Operation::WriteDefinitions,
        };
        let holds = with_actor(Some(actor), || {
            self.host().authorizer.authorize(&request).is_ok()
        });
        if holds {
            let cell = with_actor(Some(actor), || self.host().cell())?;
            if cell.owner().needs_approver() && cell.owner().fork_pin().is_none() {
                cell.owner()
                    .keep_definer(&actor.user_id)
                    .map_err(Refusal::host)?;
            }
            drop(cell);
            known.insert(actor.user_id.clone());
        }
        Ok(())
    }

    #[doc = "`pub fn propose_change(&self, scope: &ScopeQuery, actor: Option<&LocalActor>, body: &str) -> Result<Change, Refusal>`\n\n# Errors\n\n`Result<Change, Refusal>`"]
    pub fn propose_change(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<Change, Refusal> {
        let actor = self.may_propose(scope, actor)?;
        self.note_definer(Some(actor))?;
        let asked: DefinitionsProposal = read(body)?;
        named(&asked.operation)?;
        let law_changes = asked.approved_law_changes;
        let subject = match (asked.world, asked.artifacts, asked.one_person_is_enough) {
            (Some(world), None, None) => Subject::Fork { world, law_changes },
            (None, Some(artifacts), None) => Subject::Artifacts {
                artifacts,
                law_changes,
            },
            (None, None, Some(one_person_is_enough)) if law_changes.is_empty() => {
                Subject::Approvals {
                    one_person_is_enough,
                }
            }
            _ => {
                return Err(Refusal::invalid(
                    "a proposal names one of world, artifacts or onePersonIsEnough",
                ));
            }
        };
        self.host()
            .cell()?
            .owner()
            .propose_change(&asked.operation, subject, (&person(actor), self.clock_ms()))
            .map_err(|error| told(&error))
    }

    fn submitted(
        &self,
        change: &Change,
        frozen: Option<&FrozenFork>,
    ) -> Result<Option<String>, Refusal> {
        let (artifacts, law_changes) = match (&change.subject, frozen) {
            (Subject::Approvals { .. }, _) => return Ok(None),
            (
                Subject::Artifacts {
                    artifacts,
                    law_changes,
                },
                _,
            ) => (artifacts.clone(), law_changes),
            (Subject::Fork { law_changes, .. }, Some(frozen))
                if frozen.operation == change.operation =>
            {
                let cell = self.host().cell()?;
                let reader = cell.owner().read();
                let active = reader
                    .installed_definitions(None)
                    .map_err(Refusal::host)?
                    .ok_or_else(read_denied)?;
                let set = |text: &str| kernel_set::retained_artifacts(text).map_err(Refusal::host);
                let changed = promoted(
                    &set_at(&reader, active.version, &frozen.base)?,
                    &set(&frozen.canonical_set)?,
                    &set(&active.canonical_set)?,
                )?;
                (changed, law_changes)
            }
            (Subject::Fork { .. }, _) => {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    "fork.not_frozen",
                    "the fork is not held still for this change",
                    "propose the same operation again",
                ));
            }
        };
        Ok(Some(
            json!({ "artifacts": artifacts, "approvedLawChanges": law_changes }).to_string(),
        ))
    }

    fn found(
        &self,
        scope: &ScopeQuery,
        actor: &LocalActor,
        submission: Option<String>,
        frozen: Option<&FrozenFork>,
        change: &Change,
    ) -> Result<Found, Refusal> {
        let now = self.clock_ms();
        let Some(body) = &submission else {
            let plan = serde_json::to_value(&change.subject).map_err(Refusal::host)?;
            return Ok(Found {
                submission,
                plan: plan.clone(),
                findings: Findings {
                    fork_head: None,
                    candidate: change.operation.clone(),
                    diff_digest: digest(&change.subject)?,
                    reads: BTreeSet::new(),
                    dates: Vec::new(),
                    evaluated_at: now,
                    installers: BTreeSet::new(),
                    impact: String::new(),
                    plan,
                },
            });
        };
        let turn = self
            .changes
            .within(crate::runtime::PLAN_WAIT)
            .ok_or_else(busy)?;
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (plan, set, impact) = with_actor(Some(actor), || {
            let asked = (body.as_str(), Mode::Plan);
            review_definitions(self.host(), scope, Some(&actor.user_id), asked, now, &turn)
        })?;
        if plan.unchanged {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "defs.nothing_to_change",
                "these definitions are already installed",
                "change the definitions first",
            ));
        }
        let (mentions, artifacts) = Mentions::of(&set)?;
        let cell = self.host().cell()?;
        let reader = cell.owner().read();
        let model = reader.model();
        let types: BTreeSet<String> = model
            .object_types()
            .map(|kind| kind.name.as_str())
            .chain(model.interfaces().map(|shared| shared.name.as_str()))
            .map(str::to_owned)
            .collect();
        let moved = || plan.added.iter().chain(&plan.changed);
        let held = model
            .membership()
            .filter(|_held| moved().any(|artifact| artifact.kind == "membership"))
            .map(|held| held.object_type.as_str().to_owned());
        let reads = moved()
            .filter(|artifact| !WITHOUT_RECORDS.contains(&artifact.kind.as_str()))
            .filter_map(|artifact| mentions.types_of(&artifact.artifact_id, &types))
            .flatten()
            .chain(held)
            .collect();
        drop(cell);
        let dates =
            DefinitionSnapshot::law_dates(&artifacts, now).map_err(Refusal::from_compute)?;
        Ok(Found {
            plan: serde_json::to_value(&plan).map_err(Refusal::host)?,
            findings: Findings {
                fork_head: frozen.map(|frozen| frozen.head.clone()),
                candidate: plan.receipt_sha256.clone(),
                diff_digest: digest(body)?,
                reads,
                dates,
                evaluated_at: now,
                installers: frozen.map_or_else(BTreeSet::new, |frozen| frozen.installers.clone()),
                impact,
                plan: Value::Null,
            },
            submission,
        })
    }

    #[doc = "`pub fn review_change(&self, scope: &ScopeQuery, actor: Option<&LocalActor>, operation: &str, frozen: Option<&FrozenFork>) -> Result<DefinitionsChangeState, Refusal>`\n\n# Errors\n\n`Result<DefinitionsChangeState, Refusal>`"]
    pub fn review_change(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        operation: &str,
        frozen: Option<&FrozenFork>,
    ) -> Result<DefinitionsChangeState, Refusal> {
        let actor = self.may_propose(scope, actor)?;
        let change = self.change_named(operation)?;
        if change.decision != Decision::Pending {
            return self.shown(scope, actor, &change);
        }
        if frozen.is_some_and(|frozen| frozen.installers.contains("")) {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "fork.unknown_author",
                "nobody is recorded for a change of definitions in this fork",
                "make the change in a new fork",
            ));
        }
        let submission = self.submitted(&change, frozen)?;
        let found = self.found(scope, actor, submission, frozen, &change)?;
        let change = self
            .host()
            .cell()?
            .owner()
            .review_change(operation, found.submission, found.findings)
            .map_err(|error| told(&error))?;
        Ok(state_of(&change, Some(found.plan)))
    }

    #[doc = "`pub fn show_change(&self, scope: &ScopeQuery, actor: Option<&LocalActor>, body: &str) -> Result<DefinitionsChangeState, Refusal>`\n\n# Errors\n\n`Result<DefinitionsChangeState, Refusal>`"]
    pub fn show_change(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsChangeState, Refusal> {
        let actor = self.may_propose(scope, actor)?;
        let change = self.change_named(&read::<DefinitionsOperation>(body)?.operation)?;
        self.shown(scope, actor, &change)
    }

    fn shown(
        &self,
        scope: &ScopeQuery,
        actor: &LocalActor,
        change: &Change,
    ) -> Result<DefinitionsChangeState, Refusal> {
        let (Some(review), Decision::Pending) = (&change.review, change.decision) else {
            return Ok(state_of(change, None));
        };
        let plan = self.still_as_reviewed(scope, actor, (change.submission.as_deref(), review))?;
        let holds = plan.is_some();
        let state = state_of(change, plan);
        Ok(DefinitionsChangeState {
            terms: state.terms.filter(|_terms| holds),
            ..state
        })
    }

    fn still_as_reviewed(
        &self,
        scope: &ScopeQuery,
        actor: &LocalActor,
        (submission, review): (Option<&str>, &Review),
    ) -> Result<Option<Value>, Refusal> {
        let holds = |dates: Vec<String>| -> Result<bool, Refusal> {
            let cell = self.host().cell()?;
            cell.owner()
                .review_holds(review, dates)
                .map_err(Refusal::host)
        };
        let Some(body) = submission else {
            return Ok(holds(Vec::new())?.then(|| review.plan.clone()));
        };
        let turn = self
            .changes
            .within(crate::runtime::PLAN_WAIT)
            .ok_or_else(busy)?;
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let now = self.clock_ms();
        let asking = Some(actor.user_id.as_str());
        let (plan, set, impact) = with_actor(Some(actor), || {
            review_definitions(self.host(), scope, asking, (body, Mode::Review), now, &turn)
        })?;
        if plan.receipt_sha256 != review.candidate || impact != review.impact {
            return Ok(None);
        }
        let set = kernel_set::retained_artifacts(&set).map_err(Refusal::host)?;
        if !holds(DefinitionSnapshot::law_dates(&set, now).map_err(Refusal::from_compute)?)? {
            return Ok(None);
        }
        serde_json::to_value(&plan).map(Some).map_err(Refusal::host)
    }

    #[doc = "`pub fn approve_change(&self, scope: &ScopeQuery, actor: Option<&LocalActor>, body: &str) -> Result<DefinitionsChangeState, Refusal>`\n\n# Errors\n\n`Result<DefinitionsChangeState, Refusal>`"]
    pub fn approve_change(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsChangeState, Refusal> {
        let actor = self.may_propose(scope, actor)?;
        let asked: DefinitionsApproval = read(body)?;
        if !human(actor) {
            return Err(told(&CellError::ComputeRefused(NOT_INDEPENDENT)));
        }
        let held = self.change_named(&asked.operation)?;
        if held.decision == Decision::Pending
            && let Some(review) = &held.review
            && self
                .still_as_reviewed(scope, actor, (held.submission.as_deref(), review))?
                .is_none()
        {
            return Err(told(&CellError::ComputeRefused(NEEDS_FRESH_REVIEW)));
        }
        let change = self
            .host()
            .cell()?
            .owner()
            .approve_change(
                &asked.operation,
                asked.terms.into(),
                (&actor.user_id, self.clock_ms()),
            )
            .map_err(|error| told(&error))?;
        Ok(state_of(&change, None))
    }

    #[doc = "`pub fn abort_change(&self, scope: &ScopeQuery, actor: Option<&LocalActor>, body: &str) -> Result<DefinitionsChangeState, Refusal>`\n\n# Errors\n\n`Result<DefinitionsChangeState, Refusal>`"]
    pub fn abort_change(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<DefinitionsChangeState, Refusal> {
        let actor = self.may_propose(scope, actor)?;
        let change = self
            .host()
            .cell()?
            .owner()
            .abort_change(&read::<DefinitionsOperation>(body)?.operation)
            .map_err(|error| told(&error))?;
        self.shown(scope, actor, &change)
    }

    pub(crate) fn apply_change(
        &self,
        by: &crate::route_table::Installing,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        operation: &str,
    ) -> Result<DefinitionsChangeState, Refusal> {
        let actor = self.may_propose(scope, actor)?;
        let mut change = self.change_named(operation)?;
        if change.decision == Decision::Aborted {
            return Err(told(&CellError::ComputeRefused(CHANGE_CLOSED)));
        }
        if change.decision == Decision::Pending {
            let Some(review) = &change.review else {
                return Err(told(&CellError::ComputeRefused(NEEDS_FRESH_REVIEW)));
            };
            if let Some(body) = &change.submission {
                let mut body: Value = serde_json::from_str(body).map_err(Refusal::host)?;
                if let Some(fields) = body.as_object_mut() {
                    fields.insert("expectedVersion".to_owned(), json!(review.definitions.0));
                }
                let body = body.to_string();
                let _applied = self
                    .install_for(
                        by,
                        scope,
                        Some(actor),
                        (&body, InstallFor::Change(operation)),
                    )
                    .map_err(|refusal| {
                        if refusal.code == "defs.stale" {
                            told(&CellError::ComputeRefused(NEEDS_FRESH_REVIEW))
                        } else {
                            refusal
                        }
                    })?;
            } else {
                let cell = self.host().cell()?;
                let installer = Installer {
                    person: person(actor),
                    operation: Some(operation.to_owned()),
                    approver_has_access: self.host().approver_has_access(&cell, operation)?,
                    impact: String::new(),
                    rebase: None,
                };
                let _decided = cell
                    .owner()
                    .change_rule(&installer)
                    .map_err(|error| told(&error))?;
            }
            change = self.change_named(operation)?;
        }
        Ok(state_of(&change, None))
    }

    #[doc = "`pub fn decision_for(&self, world: &str, held: Option<&str>) -> Result<ForkDecision, Refusal>`\n\n# Errors\n\n`Result<ForkDecision, Refusal>`"]
    pub fn decision_for(&self, world: &str, held: Option<&str>) -> Result<ForkDecision, Refusal> {
        let cell = self.host().cell()?;
        let store = cell.owner();
        let held = held
            .map(|operation| store.change(operation))
            .transpose()
            .map_err(Refusal::host)?
            .flatten()
            .filter(|change| change.world() == Some(world))
            .map(|change| change.decision);
        let open = store
            .open_change_of(world)
            .map_err(Refusal::host)?
            .map(|change| change.operation);
        Ok(ForkDecision { held, open })
    }

    #[doc = "`pub fn abort_changes_of(&self, world: &str) -> Result<(), Refusal>`\n\n# Errors\n\n`Result<(), Refusal>`"]
    pub fn abort_changes_of(&self, world: &str) -> Result<(), Refusal> {
        let cell = self.host().cell()?;
        let store = cell.owner();
        if let Some(change) = store.open_change_of(world).map_err(Refusal::host)? {
            store
                .abort_change(&change.operation)
                .map_err(Refusal::host)?;
        }
        Ok(())
    }

    #[doc = "`pub fn frozen_for(&self) -> Result<Option<String>, Refusal>`\n\n# Errors\n\n`Result<Option<String>, Refusal>`"]
    pub fn frozen_for(&self) -> Result<Option<String>, Refusal> {
        let cell = self.host().cell()?;
        Ok(cell
            .owner()
            .frozen()
            .map_err(Refusal::host)?
            .map(|frozen| frozen.operation))
    }

    #[doc = "`pub fn settle_fork(&self, held: Option<&str>, decision: &ForkDecision) -> Result<Option<FrozenFork>, Refusal>`\n\n# Errors\n\n`Result<Option<FrozenFork>, Refusal>`"]
    pub fn settle_fork(
        &self,
        held: Option<&str>,
        decision: &ForkDecision,
    ) -> Result<Option<FrozenFork>, Refusal> {
        let cell = self.host().cell()?;
        let store = cell.owner();
        if let Some(operation) = held {
            let state = store
                .settle_fork(operation, decision.held)
                .map_err(|error| Refusal::from_cell_error(&error))?;
            if !state.is_open() {
                return Ok(None);
            }
        }
        let frozen = match (store.frozen().map_err(Refusal::host)?, &decision.open) {
            (Some(frozen), Some(open)) if frozen.operation == *open => frozen,
            (None, Some(open)) => store
                .freeze_fork(open)
                .map_err(|error| Refusal::from_cell_error(&error))?,
            (Some(_), _) | (None, None) => return Ok(None),
        };
        let pin = store.fork_pin().ok_or_else(read_denied)?;
        let set = store
            .read()
            .installed_definitions(None)
            .map_err(Refusal::host)?
            .ok_or_else(read_denied)?;
        Ok(Some(FrozenFork {
            operation: frozen.operation,
            head: frozen.head,
            base: pin.base.clone(),
            canonical_set: set.canonical_set,
            installers: store.fork_installers().map_err(Refusal::host)?,
        }))
    }

    #[doc = "`pub fn world_to_promote(&self, request: &HttpRequest, actor: Option<&LocalActor>) -> Result<Option<String>, Refusal>`\n\n# Errors\n\n`Result<Option<String>, Refusal>`"]
    pub fn world_to_promote(
        &self,
        request: &HttpRequest,
        actor: Option<&LocalActor>,
    ) -> Result<Option<String>, Refusal> {
        let _actor = self.may_propose(&scope_of(request), actor)?;
        Ok(read::<DefinitionsProposal>(&request.body)?.world)
    }

    #[doc = "`pub fn keep_proposal(&self, request: &HttpRequest, actor: Option<&LocalActor>) -> Result<Change, Refusal>`\n\n# Errors\n\n`Result<Change, Refusal>`"]
    pub fn keep_proposal(
        &self,
        request: &HttpRequest,
        actor: Option<&LocalActor>,
    ) -> Result<Change, Refusal> {
        self.propose_change(&scope_of(request), actor, &request.body)
    }

    #[doc = "`pub fn review_fork(&self, request: &HttpRequest, actor: Option<&LocalActor>, operation: &str, frozen: &FrozenFork) -> HttpResponse`"]
    pub fn review_fork(
        &self,
        request: &HttpRequest,
        actor: Option<&LocalActor>,
        operation: &str,
        frozen: &FrozenFork,
    ) -> HttpResponse {
        crate::runtime::encode_json_result(self.review_change(
            &scope_of(request),
            actor,
            operation,
            Some(frozen),
        ))
    }

    pub(crate) fn dispatch_change(
        &self,
        path: &str,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Option<Result<DefinitionsChangeState, Refusal>> {
        match path {
            PROPOSE_PATH => Some(propose_route(self, scope, actor, body)),
            APPROVE_PATH => Some(approve_route(self, scope, actor, body)),
            ABORT_PATH => Some(abort_route(self, scope, actor, body)),
            CHANGE_PATH => Some(change_route(self, scope, actor, body)),
            _ => None,
        }
    }
}

pub(crate) fn scope_of(request: &HttpRequest) -> ScopeQuery {
    let params = crate::runtime::parse_query(&request.query);
    ScopeQuery {
        org_id: params.get("orgId").cloned(),
        environment_id: params.get("environmentId").cloned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct ForkDecision`"]
pub struct ForkDecision {
    #[doc = "`pub held: Option<Decision>`"]
    pub held: Option<Decision>,
    #[doc = "`pub open: Option<String>`"]
    pub open: Option<String>,
}

fn digest(value: &(impl Serialize + ?Sized)) -> Result<String, Refusal> {
    norn_ir::canonical::domain_hash_hex(b"norn.definitions.diff/1", value).map_err(Refusal::host)
}

#[utoipa::path(post, path = "/v1/cell/definitions:propose", operation_id = "propose_cell_definitions", params(ScopeQuery), request_body = DefinitionsProposal, responses((status = 200, description = "The change and the terms to approve.", body = DefinitionsChangeState), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 409, description = "The request was refused: the operation is taken, the fork changed what main changed too (`fork.conflict`), or nothing would change.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (retryable): a change is still being checked, or the fork cannot be reached.", body = Refusal)))]
fn propose_route<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    body: &str,
) -> Result<DefinitionsChangeState, Refusal> {
    runtime
        .propose_change(scope, actor, body)
        .and_then(|change| runtime.review_change(scope, actor, &change.operation, None))
}

#[utoipa::path(post, path = "/v1/cell/definitions:approve", operation_id = "approve_cell_definitions", params(ScopeQuery), request_body = DefinitionsApproval, responses((status = 200, description = "The change with this approval.", body = DefinitionsChangeState), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 409, description = "The request was refused: what was reviewed has changed (`defs.needs_fresh_review`), the approver is not independent, or the change is closed.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (retryable): a change is still being checked, or the fork cannot be reached.", body = Refusal)))]
fn approve_route<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    body: &str,
) -> Result<DefinitionsChangeState, Refusal> {
    runtime.approve_change(scope, actor, body)
}

#[utoipa::path(post, path = "/v1/cell/definitions:abort", operation_id = "abort_cell_definitions", params(ScopeQuery), request_body = DefinitionsOperation, responses((status = 200, description = "The change, aborted unless it was already decided.", body = DefinitionsChangeState), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 409, description = "The request was refused: no such change was proposed.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (retryable): a change is still being checked, or the fork cannot be reached.", body = Refusal)))]
fn abort_route<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    body: &str,
) -> Result<DefinitionsChangeState, Refusal> {
    runtime.abort_change(scope, actor, body)
}

#[utoipa::path(post, path = "/v1/cell/definitions:change", operation_id = "read_cell_definitions_change", params(ScopeQuery), request_body = DefinitionsOperation, responses((status = 200, description = "The change as it stands.", body = DefinitionsChangeState), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 409, description = "The request was refused: no such change was proposed.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (retryable): a change is still being checked, or the fork cannot be reached.", body = Refusal)))]
fn change_route<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    body: &str,
) -> Result<DefinitionsChangeState, Refusal> {
    runtime.show_change(scope, actor, body)
}
