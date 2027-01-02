use std::borrow::Cow;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::engine::{SqlEngine, params};
use crate::error::CellError;
use crate::fork::ForkPin;
use crate::fork_rebase::{Rebase, admit_rebase, land_rebase};
use crate::promotion_core::{Approver, Evidence, Outcome, approved, one_is_enough, outcome};
pub use crate::promotion_core::{Decision, Rule};
use crate::read::{HostReader, LedgerHead};
use crate::store::install::DefinitionSnapshot;
use crate::store::{DefinitionInstallContext, HostStore, InstalledDefinitionSet};
use crate::system::META;

#[doc = "`pub const NEEDS_APPROVAL: &str`"]
pub const NEEDS_APPROVAL: &str = "defs.needs_approval";
#[doc = "`pub const NEEDS_FRESH_REVIEW: &str`"]
pub const NEEDS_FRESH_REVIEW: &str = "defs.needs_fresh_review";
#[doc = "`pub const CHANGE_CLOSED: &str`"]
pub const CHANGE_CLOSED: &str = "defs.change_closed";
#[doc = "`pub const UNKNOWN_CHANGE: &str`"]
pub const UNKNOWN_CHANGE: &str = "defs.change_unknown";
#[doc = "`pub const NOT_INDEPENDENT: &str`"]
pub const NOT_INDEPENDENT: &str = "defs.approver_not_independent";

const RULE: &str = "definitions:one_person_is_enough";
const CHANGE: &str = "definitions:change:";
const OPEN_FOR: &str = "definitions:open_for:";
const UNPROVEN: &str = "unproven:";
const DEFINERS: &str = "definitions:definers";
const INSTALLED: &str = "definitions:installed_here";
const REVIEWED: &[u8] = b"norn.definitions.reviewed/1";

#[must_use]
#[doc = "`pub fn unproven(name: &str) -> String`"]
pub fn unproven(name: &str) -> String {
    format!("{UNPROVEN}{name}")
}

fn is_or_may_be(author: &str, person: &str) -> bool {
    author == person || author.starts_with(UNPROVEN)
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc = "`pub struct Installer`"]
pub struct Installer {
    #[doc = "`pub person: String`"]
    pub person: String,
    #[doc = "`pub operation: Option<String>`"]
    pub operation: Option<String>,
    #[doc = "`pub approver_has_access: bool`"]
    pub approver_has_access: bool,
    #[doc = "`pub impact: String`"]
    pub impact: String,
    #[doc = "`pub rebase: Option<Rebase>`"]
    pub rebase: Option<Rebase>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct Review`"]
pub struct Review {
    #[doc = "`pub reviewed_inputs_digest: String`"]
    pub reviewed_inputs_digest: String,
    #[doc = "`pub diff_digest: String`"]
    pub diff_digest: String,
    #[doc = "`pub main_head: LedgerHead`"]
    pub main_head: LedgerHead,
    #[doc = "`pub fork_head: Option<LedgerHead>`"]
    pub fork_head: Option<LedgerHead>,
    #[doc = "`pub candidate: String`"]
    pub candidate: String,
    #[doc = "`pub definitions: (u64, String)`"]
    pub definitions: (u64, String),
    #[doc = "`pub reads: BTreeSet<String>`"]
    pub reads: BTreeSet<String>,
    #[doc = "`pub dates: Vec<String>`"]
    pub dates: Vec<String>,
    #[doc = "`pub evaluated_at: u64`"]
    pub evaluated_at: u64,
    #[doc = "`pub installers: BTreeSet<String>`"]
    pub installers: BTreeSet<String>,
    #[doc = "`pub impact: String`"]
    pub impact: String,
    #[doc = "`pub rule: Rule`"]
    pub rule: Rule,
    #[doc = "`pub plan: Value`"]
    pub plan: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct Findings`"]
pub struct Findings {
    #[doc = "`pub fork_head: Option<LedgerHead>`"]
    pub fork_head: Option<LedgerHead>,
    #[doc = "`pub candidate: String`"]
    pub candidate: String,
    #[doc = "`pub diff_digest: String`"]
    pub diff_digest: String,
    #[doc = "`pub reads: BTreeSet<String>`"]
    pub reads: BTreeSet<String>,
    #[doc = "`pub dates: Vec<String>`"]
    pub dates: Vec<String>,
    #[doc = "`pub evaluated_at: u64`"]
    pub evaluated_at: u64,
    #[doc = "`pub installers: BTreeSet<String>`"]
    pub installers: BTreeSet<String>,
    #[doc = "`pub impact: String`"]
    pub impact: String,
    #[doc = "`pub plan: Value`"]
    pub plan: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct Terms`"]
pub struct Terms {
    #[doc = "`pub reviewed_inputs_digest: String`"]
    pub reviewed_inputs_digest: String,
    #[doc = "`pub diff_digest: String`"]
    pub diff_digest: String,
    #[doc = "`pub expected_main_head: LedgerHead`"]
    pub expected_main_head: LedgerHead,
    #[doc = "`pub frozen_fork_head: Option<LedgerHead>`"]
    pub frozen_fork_head: Option<LedgerHead>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct Approval`"]
pub struct Approval {
    #[doc = "`pub person: String`"]
    pub person: String,
    #[doc = "`pub at_ms: u64`"]
    pub at_ms: u64,
    #[doc = "`pub terms: Terms`"]
    pub terms: Terms,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct Landed`"]
pub struct Landed {
    #[doc = "`pub definitions_version: u64`"]
    pub definitions_version: u64,
    #[doc = "`pub commit_seq: u64`"]
    pub commit_seq: u64,
    #[doc = "`pub receipt_sha256: String`"]
    pub receipt_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
#[doc = "`pub enum Subject`"]
pub enum Subject {
    #[serde(rename_all = "camelCase")]
    #[doc = "`Fork`"]
    Fork {
        #[doc = "`world: String`"]
        world: String,
        #[doc = "`law_changes: BTreeSet<String>`"]
        law_changes: BTreeSet<String>,
    },
    #[serde(rename_all = "camelCase")]
    #[doc = "`Artifacts`"]
    Artifacts {
        #[doc = "`artifacts: Vec<Value>`"]
        artifacts: Vec<Value>,
        #[doc = "`law_changes: BTreeSet<String>`"]
        law_changes: BTreeSet<String>,
    },
    #[serde(rename_all = "camelCase")]
    #[doc = "`Approvals`"]
    Approvals {
        #[doc = "`one_person_is_enough: bool`"]
        one_person_is_enough: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct Change`"]
pub struct Change {
    #[doc = "`pub operation: String`"]
    pub operation: String,
    #[doc = "`pub subject: Subject`"]
    pub subject: Subject,
    #[doc = "`pub decision: Decision`"]
    pub decision: Decision,
    #[doc = "`pub proposer: String`"]
    pub proposer: String,
    #[doc = "`pub proposed_at_ms: u64`"]
    pub proposed_at_ms: u64,
    #[doc = "`pub proposed_under: Rule`"]
    pub proposed_under: Rule,
    #[doc = "`pub holders: BTreeSet<String>`"]
    pub holders: BTreeSet<String>,
    #[doc = "`pub submission: Option<String>`"]
    pub submission: Option<String>,
    #[doc = "`pub review: Option<Review>`"]
    pub review: Option<Review>,
    #[doc = "`pub approval: Option<Approval>`"]
    pub approval: Option<Approval>,
    #[doc = "`pub landed: Option<Landed>`"]
    pub landed: Option<Landed>,
}

impl Review {
    #[must_use]
    #[doc = "`pub fn terms(&self) -> Terms`"]
    pub fn terms(&self) -> Terms {
        Terms {
            reviewed_inputs_digest: self.reviewed_inputs_digest.clone(),
            diff_digest: self.diff_digest.clone(),
            expected_main_head: self.main_head.clone(),
            frozen_fork_head: self.fork_head.clone(),
        }
    }
}

impl Change {
    #[must_use]
    #[doc = "`pub fn world(&self) -> Option<&str>`"]
    pub fn world(&self) -> Option<&str> {
        match &self.subject {
            Subject::Fork { world, .. } => Some(world),
            Subject::Artifacts { .. } | Subject::Approvals { .. } => None,
        }
    }

    fn open(&self) -> Result<(), CellError> {
        match self.decision {
            Decision::Pending => Ok(()),
            Decision::Committed | Decision::Aborted => {
                Err(CellError::ComputeRefused(CHANGE_CLOSED))
            }
        }
    }

    fn approver(&self, person: &str, has_access: bool, terms: &Terms) -> Option<Approver> {
        let review = self.review.as_ref()?;
        Some(Approver {
            proposed: is_or_may_be(&self.proposer, person),
            installed_here: review
                .installers
                .iter()
                .any(|installer| is_or_may_be(installer, person)),
            held_before: self.holders.contains(person),
            current: has_access,
            same_change: review.terms() == *terms,
        })
    }
}

pub(crate) fn read_kept<E: SqlEngine, T: serde::de::DeserializeOwned>(
    engine: &E,
    slot: &str,
) -> Result<Option<T>, CellError> {
    crate::store::meta_get(engine, slot)?
        .map(|held| serde_json::from_str(&held).map_err(CellError::from))
        .transpose()
}

pub(crate) fn keep<E: SqlEngine>(
    engine: &E,
    (slot, value): (&str, &impl Serialize),
    (held, next): (Option<Decision>, Decision),
) -> Result<(), CellError> {
    if !crate::promotion_core::may_follow(held, next) {
        return Err(CellError::ComputeRefused(CHANGE_CLOSED));
    }
    engine.execute(
        &format!(
            r#"INSERT INTO "{META}" ("key","value") VALUES (?1,?2) ON CONFLICT ("key") DO UPDATE SET "value"=excluded."value""#
        ),
        params![slot, crate::codec::canonical_json(value)?],
    )
}

pub(crate) fn kept_set<E: SqlEngine, T: serde::de::DeserializeOwned + Ord>(
    engine: &E,
    slot: &str,
) -> Result<BTreeSet<T>, CellError> {
    Ok(read_kept(engine, slot)?.unwrap_or_default())
}

pub(crate) fn add_to_set<E: SqlEngine, T: Serialize + serde::de::DeserializeOwned + Ord>(
    engine: &E,
    slot: &str,
    added: impl IntoIterator<Item = T>,
) -> Result<(), CellError> {
    let mut all: BTreeSet<T> = kept_set(engine, slot)?;
    let before = all.len();
    all.extend(added);
    if all.len() == before {
        return Ok(());
    }
    keep(engine, (slot, &all), (None, Decision::Pending))
}

fn load<E: SqlEngine>(engine: &E, operation: &str) -> Result<Option<Change>, CellError> {
    read_kept(engine, &format!("{CHANGE}{operation}"))
}

fn open_change<E: SqlEngine>(engine: &E, world: &str) -> Result<Option<Change>, CellError> {
    let Some(operation) = read_kept::<E, String>(engine, &format!("{OPEN_FOR}{world}"))? else {
        return Ok(None);
    };
    Ok(load(engine, &operation)?.filter(|change| change.decision == Decision::Pending))
}

fn save<E: SqlEngine>(engine: &E, change: &Change) -> Result<(), CellError> {
    let slot = format!("{CHANGE}{}", change.operation);
    let held = load(engine, &change.operation)?.map(|held| held.decision);
    keep(engine, (&slot, change), (held, change.decision))?;
    if held.is_none()
        && let Some(world) = change.world()
    {
        let open = format!("{OPEN_FOR}{world}");
        keep(engine, (&open, &change.operation), (None, change.decision))?;
    }
    Ok(())
}

fn people<E: SqlEngine>(engine: &E, installed: bool) -> Result<BTreeSet<String>, CellError> {
    kept_set(engine, if installed { INSTALLED } else { DEFINERS })
}

pub(crate) fn add_installers<E: SqlEngine>(
    engine: &E,
    people: impl IntoIterator<Item = String>,
) -> Result<(), CellError> {
    add_to_set(engine, INSTALLED, people)
}

pub(crate) fn holders<E: SqlEngine>(engine: &E) -> Result<u64, CellError> {
    u64::try_from(people(engine, false)?.len()).map_err(|_error| CellError::OutOfRange("holders"))
}

fn rule<E: SqlEngine>(engine: &E) -> Result<Rule, CellError> {
    if read_kept::<E, bool>(engine, RULE)?.unwrap_or_default() {
        return Ok(Rule::Waived);
    }
    Ok(if one_is_enough(Rule::Solo, holders(engine)?) {
        Rule::Solo
    } else {
        Rule::Second
    })
}

fn read_since<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    review: &Review,
) -> Result<bool, CellError> {
    let since = review.main_head.commits;
    let kinds: BTreeSet<String> = review
        .reads
        .iter()
        .flat_map(|object_type| reader.kinds_of(object_type))
        .collect();
    for object_type in &kinds {
        let Some(head) = reader.type_head(object_type, since)? else {
            return Ok(true);
        };
        if head.written > since || head.unlinked > since || head.defined > since {
            return Ok(true);
        }
    }
    Ok(false)
}

fn inputs_hold<E: SqlEngine>(
    engine: &E,
    reader: &HostReader<'_, E>,
    review: &Review,
    dates: impl FnOnce() -> Result<Vec<String>, CellError>,
) -> Result<bool, CellError> {
    Ok(
        reader.active_definitions_identity()?.as_ref() == Some(&review.definitions)
            && rule(engine)? == review.rule
            && !read_since(reader, review)?
            && (review.dates.is_empty() || dates()? == review.dates),
    )
}

fn judged<E: SqlEngine>(
    engine: &E,
    reader: &HostReader<'_, E>,
    (change, candidate): (&Change, &str),
    by: &Installer,
    dates: impl FnOnce() -> Result<Vec<String>, CellError>,
) -> Result<Outcome, CellError> {
    let Some(review) = &change.review else {
        return Ok(Outcome::Refused);
    };
    let approver = change.approval.as_ref().and_then(|approval| {
        change.approver(&approval.person, by.approver_has_access, &approval.terms)
    });
    Ok(outcome(
        change.decision,
        Evidence {
            same_change: review.candidate == candidate,
            descends: reader.holds_receipt(&review.main_head)?,
            inputs_hold: review.impact == by.impact && inputs_hold(engine, reader, review, dates)?,
            approved: approved(
                change.proposed_under,
                rule(engine)?,
                holders(engine)?,
                approver,
            ),
        },
    ))
}

const fn may_install(outcome: Outcome) -> Result<(), CellError> {
    match outcome {
        Outcome::Install => Ok(()),
        Outcome::FreshReview => Err(CellError::ComputeRefused(NEEDS_FRESH_REVIEW)),
        Outcome::Replay => Err(CellError::ComputeRefused(CHANGE_CLOSED)),
        Outcome::Refused => Err(CellError::ComputeRefused(NEEDS_APPROVAL)),
    }
}

pub(crate) fn admit_install<'a, E: SqlEngine>(
    engine: &E,
    reader: &HostReader<'_, E>,
    install: &DefinitionInstallContext<'a>,
    fork: Option<&ForkPin>,
) -> Result<Cow<'a, Value>, CellError> {
    let diff = &install.input.diff;
    if let Some(pin) = fork {
        if let Some(rebase) = install.by.and_then(|by| by.rebase.as_ref()) {
            admit_rebase(engine, reader, pin, rebase)?;
        }
        let person = install.by.map_or("", |by| by.person.as_str());
        add_installers(engine, [person.to_owned()])?;
        return Ok(Cow::Borrowed(diff));
    }
    if install.by.is_some_and(|by| by.rebase.is_some()) {
        return Err(CellError::WorldSimulationForbidden);
    }
    let operation = install.by.and_then(|by| by.operation.as_deref());
    let note = match (install.by, operation) {
        (Some(by), Some(operation)) => {
            let change =
                load(engine, operation)?.ok_or(CellError::ComputeRefused(UNKNOWN_CHANGE))?;
            let candidate = install.input.receipt_sha256.as_str();
            may_install(judged(engine, reader, (&change, candidate), by, || {
                let set: Vec<norn_ir::ArtifactEnvelope> =
                    serde_json::from_str(&install.input.canonical_set)?;
                DefinitionSnapshot::law_dates(&set, install.input.installed_at)
            })?)?;
            json!({
                "operation": change.operation,
                "proposedBy": change.proposer,
                "approvedBy": change.approval.as_ref().map(|approval| &approval.person),
                "installedBy": by.person,
                "rule": rule(engine)?,
                "terms": change.review.as_ref().map(Review::terms),
            })
        }
        _ if !engine.needs_approver() || install.input.readmission.is_some() => {
            return Ok(Cow::Borrowed(diff));
        }
        (Some(by), None) => {
            let now = rule(engine)?;
            if !approved(now, now, holders(engine)?, None) {
                return Err(CellError::ComputeRefused(NEEDS_APPROVAL));
            }
            json!({ "installedBy": by.person, "rule": now })
        }
        (None, _) => return Err(CellError::ComputeRefused(NEEDS_APPROVAL)),
    };
    let mut noted = diff.clone();
    match &mut noted {
        Value::Object(fields) => {
            fields.insert("approval".to_owned(), note);
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            noted = json!({ "approval": note });
        }
    }
    Ok(Cow::Owned(noted))
}

pub(crate) fn landed(installed: &InstalledDefinitionSet) -> Landed {
    Landed {
        definitions_version: installed.version,
        commit_seq: installed.commit_seq,
        receipt_sha256: installed.receipt_sha256.clone(),
    }
}

pub(crate) fn land<E: SqlEngine>(
    engine: &E,
    install: &DefinitionInstallContext<'_>,
    installed: &InstalledDefinitionSet,
) -> Result<(), CellError> {
    if let Some(rebase) = install.by.and_then(|by| by.rebase.as_ref()) {
        return land_rebase(engine, rebase, installed);
    }
    let Some(operation) = install.by.and_then(|by| by.operation.as_deref()) else {
        return Ok(());
    };
    let mut change = load(engine, operation)?.ok_or(CellError::ComputeRefused(UNKNOWN_CHANGE))?;
    change.open()?;
    change.decision = Decision::Committed;
    change.landed = Some(landed(installed));
    save(engine, &change)
}

impl<E: SqlEngine> HostStore<E> {
    #[must_use]
    #[doc = "`pub fn needs_approver(&self) -> bool`"]
    pub fn needs_approver(&self) -> bool {
        self.conn.needs_approver()
    }

    #[doc = "`pub fn keep_definer(&self, person: &str) -> Result<(), CellError>`\n\n# Errors\n\n`Result<(), CellError>`"]
    pub fn keep_definer(&self, person: &str) -> Result<(), CellError> {
        self.write_tx(|| add_to_set(&self.conn, DEFINERS, [person.to_owned()]))
    }

    #[doc = "`pub fn change(&self, operation: &str) -> Result<Option<Change>, CellError>`\n\n# Errors\n\n`Result<Option<Change>, CellError>`"]
    pub fn change(&self, operation: &str) -> Result<Option<Change>, CellError> {
        load(&self.conn, operation)
    }

    #[doc = "`pub fn open_change_of(&self, world: &str) -> Result<Option<Change>, CellError>`\n\n# Errors\n\n`Result<Option<Change>, CellError>`"]
    pub fn open_change_of(&self, world: &str) -> Result<Option<Change>, CellError> {
        open_change(&self.conn, world)
    }

    #[doc = "`pub fn propose_change(&self, operation: &str, subject: Subject, (proposer, now_ms): (&str, u64)) -> Result<Change, CellError>`\n\n# Errors\n\n`Result<Change, CellError>`"]
    pub fn propose_change(
        &self,
        operation: &str,
        subject: Subject,
        (proposer, now_ms): (&str, u64),
    ) -> Result<Change, CellError> {
        if self.fork.is_some() {
            return Err(CellError::WorldPerformForbidden);
        }
        self.write_tx(|| {
            if let Some(held) = load(&self.conn, operation)? {
                return if held.subject == subject && held.proposer == proposer {
                    Ok(held)
                } else {
                    Err(CellError::IdempotencyConflict(operation.to_owned()))
                };
            }
            let waives = matches!(
                subject,
                Subject::Approvals {
                    one_person_is_enough: true
                }
            );
            let change = Change {
                operation: operation.to_owned(),
                subject,
                decision: Decision::Pending,
                proposer: proposer.to_owned(),
                proposed_at_ms: now_ms,
                proposed_under: if waives {
                    Rule::Second
                } else {
                    rule(&self.conn)?
                },
                holders: people(&self.conn, false)?,
                submission: None,
                review: None,
                approval: None,
                landed: None,
            };
            if let Some(world) = change.world()
                && self.open_change_of(world)?.is_some()
            {
                return Err(CellError::IdempotencyConflict(operation.to_owned()));
            }
            save(&self.conn, &change)?;
            Ok(change)
        })
    }

    #[doc = "`pub fn review_holds(&self, review: &Review, dates: Vec<String>) -> Result<bool, CellError>`\n\n# Errors\n\n`Result<bool, CellError>`"]
    pub fn review_holds(&self, review: &Review, dates: Vec<String>) -> Result<bool, CellError> {
        inputs_hold(&self.conn, &self.read(), review, || Ok(dates))
    }

    #[doc = "`pub fn review_change(&self, operation: &str, submission: Option<String>, mut found: Findings) -> Result<Change, CellError>`\n\n# Errors\n\n`Result<Change, CellError>`"]
    pub fn review_change(
        &self,
        operation: &str,
        submission: Option<String>,
        mut found: Findings,
    ) -> Result<Change, CellError> {
        let impact = std::mem::take(&mut found.impact);
        self.write_tx(|| {
            let mut change =
                load(&self.conn, operation)?.ok_or(CellError::ComputeRefused(UNKNOWN_CHANGE))?;
            change.open()?;
            let reader = self.read();
            if let Some(held) = &change.review
                && held.candidate == found.candidate
                && held.diff_digest == found.diff_digest
                && held.fork_head == found.fork_head
                && held.installers == found.installers
                && held.impact == impact
                && held.dates == found.dates
                && held.reads == found.reads
                && inputs_hold(&self.conn, &reader, held, || Ok(found.dates.clone()))?
            {
                return Ok(change);
            }
            let definitions = reader
                .active_definitions_identity()?
                .ok_or(CellError::ComputeRefused(NEEDS_FRESH_REVIEW))?;
            let (main_head, rule) = (self.verified_head()?, rule(&self.conn)?);
            let digest = norn_ir::canonical::domain_hash_hex(
                REVIEWED,
                &(&definitions, &main_head, rule, &found),
            )?;
            change.submission = submission;
            change.approval = None;
            change.review = Some(Review {
                reviewed_inputs_digest: digest,
                diff_digest: found.diff_digest,
                main_head,
                fork_head: found.fork_head,
                candidate: found.candidate,
                definitions,
                reads: found.reads,
                dates: found.dates,
                evaluated_at: found.evaluated_at,
                installers: found.installers,
                impact,
                rule,
                plan: found.plan,
            });
            save(&self.conn, &change)?;
            Ok(change)
        })
    }

    #[doc = "`pub fn approve_change(&self, operation: &str, terms: Terms, (person, now_ms): (&str, u64)) -> Result<Change, CellError>`\n\n# Errors\n\n`Result<Change, CellError>`"]
    pub fn approve_change(
        &self,
        operation: &str,
        terms: Terms,
        (person, now_ms): (&str, u64),
    ) -> Result<Change, CellError> {
        self.write_tx(|| {
            let mut change =
                load(&self.conn, operation)?.ok_or(CellError::ComputeRefused(UNKNOWN_CHANGE))?;
            change.open()?;
            let review = change
                .review
                .as_ref()
                .filter(|review| review.terms() == terms)
                .ok_or(CellError::ComputeRefused(NEEDS_FRESH_REVIEW))?;
            if !inputs_hold(&self.conn, &self.read(), review, || {
                Ok(review.dates.clone())
            })? {
                return Err(CellError::ComputeRefused(NEEDS_FRESH_REVIEW));
            }
            let who = change.approver(person, true, &terms);
            if !approved(Rule::Second, Rule::Second, holders(&self.conn)?, who) {
                return Err(CellError::ComputeRefused(NOT_INDEPENDENT));
            }
            change.approval = Some(Approval {
                person: person.to_owned(),
                at_ms: now_ms,
                terms,
            });
            save(&self.conn, &change)?;
            Ok(change)
        })
    }

    #[doc = "`pub fn abort_change(&self, operation: &str) -> Result<Change, CellError>`\n\n# Errors\n\n`Result<Change, CellError>`"]
    pub fn abort_change(&self, operation: &str) -> Result<Change, CellError> {
        self.write_tx(|| {
            let mut change =
                load(&self.conn, operation)?.ok_or(CellError::ComputeRefused(UNKNOWN_CHANGE))?;
            if change.decision == Decision::Pending {
                change.decision = Decision::Aborted;
                save(&self.conn, &change)?;
            }
            Ok(change)
        })
    }

    #[doc = "`pub fn change_rule(&self, by: &Installer) -> Result<Change, CellError>`\n\n# Errors\n\n`Result<Change, CellError>`"]
    pub fn change_rule(&self, by: &Installer) -> Result<Change, CellError> {
        self.write_tx(|| {
            let operation = by.operation.as_deref().unwrap_or_default();
            let mut change =
                load(&self.conn, operation)?.ok_or(CellError::ComputeRefused(UNKNOWN_CHANGE))?;
            let Subject::Approvals {
                one_person_is_enough,
            } = change.subject
            else {
                return Err(CellError::ComputeRefused(UNKNOWN_CHANGE));
            };
            if change.decision == Decision::Committed {
                return Ok(change);
            }
            let reader = self.read();
            let candidate = change
                .review
                .as_ref()
                .map_or_else(String::new, |review| review.candidate.clone());
            may_install(judged(
                &self.conn,
                &reader,
                (&change, &candidate),
                by,
                || Ok(Vec::new()),
            )?)?;
            let held = Some(change.decision);
            keep(
                &self.conn,
                (RULE, &one_person_is_enough),
                (held, Decision::Committed),
            )?;
            change.decision = Decision::Committed;
            save(&self.conn, &change)?;
            Ok(change)
        })
    }

    #[doc = "`pub fn fork_installers(&self) -> Result<BTreeSet<String>, CellError>`\n\n# Errors\n\n`Result<BTreeSet<String>, CellError>`"]
    pub fn fork_installers(&self) -> Result<BTreeSet<String>, CellError> {
        people(&self.conn, true)
    }
}
