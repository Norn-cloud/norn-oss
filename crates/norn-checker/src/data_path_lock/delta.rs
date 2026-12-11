//! Monotone-widening comparison of a candidate lockfile against an approved
//! baseline, rendered in Checked English.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::{
    DATA_PATH_LOCK_REVIEW_REQUIRED, DataPathEntry, DataPathLockfile, Grant, PathKind, TERMINAL_MARK,
};
use crate::formal::{
    LawLockVerdict, LawSetEntryStatus, LockEvidence, check_law_set_lock, check_law_weakening,
};
use crate::{Diagnostic, DiagnosticCode, DiagnosticSeverity, RemediationHint};

const DELTA_FORMAT: &str = "norn.data_path_delta/1";

/// Outcome of one comparison, ordered from safest to strictest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeltaVerdict {
    /// Identical semantics or a pure rename.
    Safe,
    /// Strictly narrower: fewer readers, sources or transitions, or stronger guards and laws.
    Narrowed,
    /// A widening, weakening or undecided change; fails closed until reviewed.
    ReviewRequired,
}

impl DeltaVerdict {
    /// The stable wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Narrowed => "narrowed",
            Self::ReviewRequired => "review_required",
        }
    }
}

/// The explained change to one path or law.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathDelta {
    /// Candidate path id, baseline id for a removed path, or `law:<id>`.
    pub path_id: String,
    /// Widenings and weakenings that require review.
    pub review: Vec<String>,
    /// Strict narrowings and strengthenings.
    pub narrowed: Vec<String>,
    /// Changes that neither widen nor narrow.
    pub notes: Vec<String>,
    /// Concrete counterexamples and attack witnesses.
    pub witnesses: Vec<String>,
}

impl PathDelta {
    fn new(path_id: &str) -> Self {
        Self {
            path_id: path_id.to_owned(),
            ..Self::default()
        }
    }

    /// The strictest outcome this change carries.
    #[must_use]
    pub fn verdict(&self) -> DeltaVerdict {
        if !self.review.is_empty() {
            DeltaVerdict::ReviewRequired
        } else if self.narrowed.is_empty() {
            DeltaVerdict::Safe
        } else {
            DeltaVerdict::Narrowed
        }
    }

    fn is_empty(&self) -> bool {
        self.review.is_empty()
            && self.narrowed.is_empty()
            && self.notes.is_empty()
            && self.witnesses.is_empty()
    }

    fn to_json_value(&self) -> Value {
        json!({
            "pathId": self.path_id,
            "verdict": self.verdict().as_str(),
            "review": self.review,
            "narrowed": self.narrowed,
            "notes": self.notes,
            "witnesses": self.witnesses,
        })
    }
}

/// Every explained change between an approved baseline and a candidate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataPathDelta {
    /// Digest of the approved baseline lockfile.
    pub baseline_digest: String,
    /// Digest of the candidate lockfile.
    pub candidate_digest: String,
    /// Changed paths and laws, in candidate order then removals.
    pub changes: Vec<PathDelta>,
    /// Witness-backed `RED-TEAM-1` findings over the candidate.
    pub advisories: Vec<String>,
}

impl DataPathDelta {
    /// The strictest outcome over every change.
    #[must_use]
    pub fn verdict(&self) -> DeltaVerdict {
        self.changes
            .iter()
            .map(PathDelta::verdict)
            .max()
            .unwrap_or(DeltaVerdict::Safe)
    }

    /// Whether the candidate must not pass without review.
    #[must_use]
    pub fn requires_review(&self) -> bool {
        self.verdict() == DeltaVerdict::ReviewRequired
    }

    /// One error per review reason and per witness.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.changes
            .iter()
            .filter(|change| change.verdict() == DeltaVerdict::ReviewRequired)
            .flat_map(|change| {
                let witnesses = change
                    .witnesses
                    .iter()
                    .map(|witness| format!("witness: {witness}"));
                change.review.iter().cloned().chain(witnesses)
            })
            .map(|reason| Diagnostic {
                code: DiagnosticCode::new(DATA_PATH_LOCK_REVIEW_REQUIRED),
                severity: DiagnosticSeverity::Error,
                message: format!("Data-path change requires review: {reason}"),
                span: None,
                artifact_id: None,
                remediation: RemediationHint::None,
                witness: None,
            })
            .collect()
    }

    /// Canonical JSON form, diagnostics included.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("format".to_owned(), json!(DELTA_FORMAT));
        map.insert("verdict".to_owned(), json!(self.verdict().as_str()));
        map.insert("requiresReview".to_owned(), json!(self.requires_review()));
        map.insert("baselineDigest".to_owned(), json!(self.baseline_digest));
        map.insert("candidateDigest".to_owned(), json!(self.candidate_digest));
        map.insert(
            "changes".to_owned(),
            Value::Array(self.changes.iter().map(PathDelta::to_json_value).collect()),
        );
        map.insert("advisories".to_owned(), json!(self.advisories));
        map.insert(
            "diagnostics".to_owned(),
            Value::Array(self.diagnostics().iter().map(Diagnostic::to_json).collect()),
        );
        Value::Object(map)
    }
}

/// Compare `candidate` against the approved `baseline`.
#[must_use]
pub fn diff_data_path_lockfiles(
    baseline: &DataPathLockfile,
    candidate: &DataPathLockfile,
) -> DataPathDelta {
    let mut changes = Vec::new();
    incomplete_changes(baseline, candidate, &mut changes);
    let by_id: BTreeMap<&str, &DataPathEntry> = baseline
        .paths
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    let candidate_ids: BTreeSet<&str> = candidate
        .paths
        .iter()
        .map(|entry| entry.id.as_str())
        .collect();
    let mut renamed: BTreeMap<String, Vec<&DataPathEntry>> = BTreeMap::new();
    for entry in &baseline.paths {
        if !BTreeSet::contains(&candidate_ids, entry.id.as_str()) {
            renamed.entry(entry.semantics()).or_default().push(entry);
        }
    }
    let writers = writers_by_sink(candidate);
    for entry in &candidate.paths {
        let delta = match by_id.get(entry.id.as_str()) {
            Some(old) => compare_pair(old, entry, &writers),
            None => match renamed.get_mut(&entry.semantics()).and_then(Vec::pop) {
                Some(old) => {
                    let mut delta = PathDelta::new(&entry.id);
                    delta.notes.push(format!(
                        "`{}` renames `{}` with identical guards, grants and transforms",
                        entry.origin, old.origin
                    ));
                    delta
                }
                None => new_path(entry, &writers),
            },
        };
        if !delta.is_empty() {
            changes.push(delta);
        }
    }
    for old in renamed.into_values().flatten() {
        let mut delta = PathDelta::new(&old.id);
        delta.narrowed.push(format!(
            "`{}` is no longer reachable via `{}`",
            old.sink, old.origin
        ));
        changes.push(delta);
    }
    law_changes(baseline, candidate, &mut changes);
    DataPathDelta {
        baseline_digest: baseline
            .digest()
            .unwrap_or_else(|error| format!("unavailable: {error}")),
        candidate_digest: candidate
            .digest()
            .unwrap_or_else(|error| format!("unavailable: {error}")),
        changes,
        advisories: candidate.advisories.clone(),
    }
}

fn incomplete_changes(
    baseline: &DataPathLockfile,
    candidate: &DataPathLockfile,
    changes: &mut Vec<PathDelta>,
) {
    let mut delta = PathDelta::new("extraction");
    for (side, lockfile) in [("baseline", baseline), ("candidate", candidate)] {
        for reason in &lockfile.incomplete {
            delta.review.push(format!(
                "The {side} data-path extraction is incomplete, so safety is unknown: {reason}"
            ));
        }
        if let Err(error) = lockfile.digest() {
            delta.review.push(format!(
                "The {side} lockfile has no canonical digest: {error}"
            ));
        }
    }
    if !delta.is_empty() {
        changes.push(delta);
    }
}

type Writers<'a> = BTreeMap<&'a str, Vec<&'a DataPathEntry>>;

fn writers_by_sink(candidate: &DataPathLockfile) -> Writers<'_> {
    let mut writers: Writers<'_> = BTreeMap::new();
    for entry in &candidate.paths {
        if entry.kind == PathKind::Write {
            writers.entry(entry.sink.as_str()).or_default().push(entry);
        }
    }
    writers
}

fn role_name(grant: &Grant) -> String {
    let clauses: Vec<String> = grant
        .roles
        .iter()
        .map(|clause| {
            let roles: Vec<String> = clause.iter().map(|role| format!("`{role}`")).collect();
            roles.join(" or ")
        })
        .collect();
    match clauses.as_slice() {
        [] => "Any caller".to_owned(),
        [only] => format!("Role {only}"),
        _ => {
            let shown: Vec<String> = clauses
                .iter()
                .map(|clause| {
                    if clause.contains(" or ") {
                        format!("({clause})")
                    } else {
                        clause.clone()
                    }
                })
                .collect();
            format!("Roles {}", shown.join(" and "))
        }
    }
}

fn reach(entry: &DataPathEntry, delta: &mut PathDelta, target: &str) {
    let roles: BTreeSet<String> = entry.grants.iter().map(role_name).collect();
    if roles.is_empty() {
        delta.review.push(format!(
            "`{target}` is now reachable via `{}` without any declared grant",
            entry.origin
        ));
    }
    for role in roles {
        delta.review.push(format!(
            "{role} can now reach `{target}` via `{}`",
            entry.origin
        ));
    }
}

fn new_path(entry: &DataPathEntry, writers: &Writers<'_>) -> PathDelta {
    let mut delta = PathDelta::new(&entry.id);
    reach(entry, &mut delta, &entry.sink);
    for source in entry
        .sources
        .iter()
        .filter(|source| entry.is_marked(source))
    {
        reach_via_sink(entry, &mut delta, source);
    }
    for item in &entry.declassifications {
        delta.review.push(declassifies(entry, item));
    }
    for edge in &entry.opaque {
        delta.review.push(opaque_edge(entry, edge));
    }
    for transition in &entry.transitions {
        resurrection(entry, transition, &mut delta);
    }
    split_to_bypass(entry, writers, &mut delta);
    delta
}

fn reach_via_sink(entry: &DataPathEntry, delta: &mut PathDelta, source: &str) {
    let roles: BTreeSet<String> = entry.grants.iter().map(role_name).collect();
    if roles.is_empty() {
        delta.review.push(format!(
            "`{source}` now flows into `{}` via `{}`",
            entry.sink, entry.origin
        ));
    }
    for role in roles {
        delta.review.push(format!(
            "{role} can now reach `{source}` via `{}`",
            entry.sink
        ));
    }
}

fn declassifies(entry: &DataPathEntry, item: &str) -> String {
    format!(
        "`{}` newly declassifies `{item}` on the way to `{}`",
        entry.origin, entry.sink
    )
}

fn opaque_edge(entry: &DataPathEntry, edge: &str) -> String {
    format!(
        "New opaque edge on `{}` via `{}`: {edge}",
        entry.sink, entry.origin
    )
}

fn resurrection(entry: &DataPathEntry, transition: &str, delta: &mut PathDelta) {
    if let Some(shown) = transition.strip_suffix(TERMINAL_MARK) {
        delta.witnesses.push(format!(
            "State resurrection: `{}` moves `{}` out of a terminal state via `{shown}`",
            entry.origin, entry.sink
        ));
    }
}

fn split_to_bypass(entry: &DataPathEntry, writers: &Writers<'_>, delta: &mut PathDelta) {
    if entry.kind != PathKind::Write {
        return;
    }
    for other in writers
        .get(entry.sink.as_str())
        .map_or(&[][..], Vec::as_slice)
    {
        if other.origin == entry.origin {
            continue;
        }
        for guard in other.guards.difference(&entry.guards) {
            if guard_kept_by_any(guard, &entry.guards).is_none() {
                delta.witnesses.push(format!(
                    "Split-to-bypass: `{}` writes `{}` without guard `{guard}` that `{}` enforces",
                    entry.origin, entry.sink, other.origin
                ));
            }
        }
    }
}

fn guard_kept_by_any(old: &str, candidates: &BTreeSet<String>) -> Option<LockEvidence> {
    candidates
        .iter()
        .filter_map(|new| guard_kept(old, new))
        .min_by_key(|evidence| matches!(evidence, LockEvidence::CheckedProof))
}

fn guard_kept(old: &str, new: &str) -> Option<LockEvidence> {
    if old == new {
        return Some(LockEvidence::StructuralIdentity);
    }
    let pair = |prefix: &str| Some((old.strip_prefix(prefix)?, new.strip_prefix(prefix)?));
    let (old_allowed, new_allowed) = if let Some((old_refusal, new_refusal)) = pair("refuse:") {
        (
            format!("not ({old_refusal})"),
            format!("not ({new_refusal})"),
        )
    } else if let Some((old_require, new_require)) = pair("require:") {
        (format!("({old_require})"), format!("({new_require})"))
    } else {
        return None;
    };
    match check_law_weakening(&old_allowed, &new_allowed, &[]).verdict {
        LawLockVerdict::Kept { evidence } => Some(evidence),
        LawLockVerdict::Weaker { .. } | LawLockVerdict::Unknown { .. } => None,
    }
}

fn compare_pair(old: &DataPathEntry, new: &DataPathEntry, writers: &Writers<'_>) -> PathDelta {
    let mut delta = PathDelta::new(&new.id);
    grant_changes(old, new, &mut delta);
    source_changes(old, new, &mut delta);
    guard_changes(old, new, &mut delta);
    label_changes(old, new, &mut delta);
    for added in new.control.difference(&old.control) {
        delta.review.push(format!(
            "`{}` via `{}` now depends on `{added}` through a guard or filter (implicit flow)",
            new.sink, new.origin
        ));
    }
    for removed in old.control.difference(&new.control) {
        delta
            .narrowed
            .push(format!("`{}` no longer depends on `{removed}`", new.sink));
    }
    for added in new.declassifications.difference(&old.declassifications) {
        delta.review.push(declassifies(new, added));
    }
    for removed in old.declassifications.difference(&new.declassifications) {
        delta.narrowed.push(format!(
            "`{}` no longer declassifies `{removed}`",
            new.origin
        ));
    }
    for added in new.transitions.difference(&old.transitions) {
        delta.review.push(format!(
            "`{}` can now move `{}` along transition `{}`",
            new.origin,
            new.sink,
            added.trim_end_matches(TERMINAL_MARK)
        ));
        resurrection(new, added, &mut delta);
    }
    for removed in old.transitions.difference(&new.transitions) {
        delta.narrowed.push(format!(
            "`{}` no longer fires transition `{}`",
            new.origin,
            removed.trim_end_matches(TERMINAL_MARK)
        ));
    }
    for added in new.opaque.difference(&old.opaque) {
        delta.review.push(opaque_edge(new, added));
    }
    for removed in old.opaque.difference(&new.opaque) {
        if matches!(new.kind, PathKind::Read | PathKind::View)
            && removed.starts_with(super::extract::access::GENERIC_POLICY_PREFIX)
        {
            delta.review.push(format!(
                "Removing generic governance from `{}` may restore fallback access: {removed}",
                new.sink
            ));
        } else {
            delta
                .narrowed
                .push(format!("Opaque edge on `{}` is gone: {removed}", new.sink));
        }
    }
    if old.transform != new.transform {
        if new.is_sensitive() {
            delta.review.push(format!(
                "The transform feeding `{}` via `{}` changed on a sensitive path",
                new.sink, new.origin
            ));
        } else {
            delta.notes.push(format!(
                "The transform feeding `{}` changed on a non-sensitive path",
                new.sink
            ));
        }
    }
    if !delta.review.is_empty() {
        split_to_bypass(new, writers, &mut delta);
    }
    delta
}

fn covered(grant: &Grant, by: &BTreeSet<Grant>) -> bool {
    by.iter().any(|other| other.covers(grant))
}

fn grant_changes(old: &DataPathEntry, new: &DataPathEntry, delta: &mut PathDelta) {
    for grant in &new.grants {
        if covered(grant, &old.grants) {
            continue;
        }
        let shown: Vec<&str> = grant.conditions.iter().map(String::as_str).collect();
        let terms = if shown.is_empty() {
            String::new()
        } else {
            format!(" under only [{}]", shown.join(", "))
        };
        delta.review.push(format!(
            "{} can now reach `{}` via `{}`{terms}",
            role_name(grant),
            new.sink,
            new.origin
        ));
    }
    for grant in &old.grants {
        if !covered(grant, &new.grants) {
            delta.narrowed.push(format!(
                "{} can no longer reach `{}` via `{}` on the same terms",
                role_name(grant),
                new.sink,
                new.origin
            ));
        }
    }
}

fn source_changes(old: &DataPathEntry, new: &DataPathEntry, delta: &mut PathDelta) {
    for added in new.sources.difference(&old.sources) {
        if new.kind == PathKind::Read && !new.is_marked(added) {
            delta.notes.push(format!(
                "`{}` now exposes the unmarked field `{added}`",
                new.sink
            ));
        } else {
            reach_via_sink(new, delta, added);
        }
    }
    for removed in old.sources.difference(&new.sources) {
        delta
            .narrowed
            .push(format!("`{removed}` no longer flows into `{}`", new.sink));
    }
}

fn guard_changes(old: &DataPathEntry, new: &DataPathEntry, delta: &mut PathDelta) {
    for removed in old.guards.difference(&new.guards) {
        if let Some(evidence) = guard_kept_by_any(removed, &new.guards) {
            delta.narrowed.push(format!(
                "Guard `{removed}` on `{}` is kept or strengthened ({})",
                new.sink,
                evidence_label(evidence)
            ));
        } else {
            delta.review.push(format!(
                "Guard `{removed}` no longer protects `{}` via `{}`",
                new.sink, new.origin
            ));
        }
    }
    for added in new.guards.difference(&old.guards) {
        delta
            .narrowed
            .push(format!("Guard `{added}` now protects `{}`", new.sink));
    }
}

const fn evidence_label(evidence: LockEvidence) -> &'static str {
    match evidence {
        LockEvidence::CheckedProof => "checked proof",
        LockEvidence::StructuralIdentity => "structural",
    }
}

fn label_changes(old: &DataPathEntry, new: &DataPathEntry, delta: &mut PathDelta) {
    for removed in old.markings.difference(&new.markings) {
        let (field, marking) = removed.split_once(':').unwrap_or((removed.as_str(), ""));
        if BTreeSet::contains(&new.sources, field)
            || new.sink == field
            || new.kind == PathKind::Read
        {
            delta.review.push(format!(
                "`{field}` lost marking `{marking}` on `{}`",
                new.sink
            ));
        } else {
            delta.narrowed.push(format!(
                "`{field}` with marking `{marking}` left `{}`",
                new.sink
            ));
        }
    }
    for added in new.markings.difference(&old.markings) {
        delta
            .narrowed
            .push(format!("`{added}` now labels `{}`", new.sink));
    }
    for removed in old.laws.difference(&new.laws) {
        delta
            .review
            .push(format!("Law `{removed}` no longer governs `{}`", new.sink));
    }
    for added in new.laws.difference(&old.laws) {
        delta
            .narrowed
            .push(format!("Law `{added}` now governs `{}`", new.sink));
    }
}

fn law_changes(
    baseline: &DataPathLockfile,
    candidate: &DataPathLockfile,
    changes: &mut Vec<PathDelta>,
) {
    for entry in check_law_set_lock(&baseline.laws, &candidate.laws).entries {
        let id = entry.law_id;
        let mut delta = PathDelta::new(&format!("law:{id}"));
        match entry.status {
            LawSetEntryStatus::Kept {
                evidence: LockEvidence::StructuralIdentity,
            } => continue,
            LawSetEntryStatus::Kept {
                evidence: LockEvidence::CheckedProof,
            } => delta.narrowed.push(format!(
                "Law `{id}` is kept or strengthened (checked proof)"
            )),
            LawSetEntryStatus::Added => delta.narrowed.push(format!("Law `{id}` was added")),
            LawSetEntryStatus::Removed => delta.review.push(format!("Law `{id}` was removed")),
            LawSetEntryStatus::Weaker {
                counterexample,
                runtime_confirmed,
            } => {
                delta.review.push(format!(
                    "Law `{id}` was weakened: the candidate admits a state the baseline refused"
                ));
                let shown: Vec<String> = counterexample
                    .iter()
                    .map(|(name, value)| format!("{name} = {value}"))
                    .collect();
                let evidence = if runtime_confirmed {
                    "runtime-confirmed"
                } else {
                    "solver-only"
                };
                delta.witnesses.push(format!(
                    "Counterexample for `{id}` ({evidence}): {}",
                    shown.join(", ")
                ));
            }
            LawSetEntryStatus::Unknown { reason } => delta.review.push(format!(
                "Law `{id}` changed and could not be proven safe: {reason}"
            )),
        }
        changes.push(delta);
    }
}
