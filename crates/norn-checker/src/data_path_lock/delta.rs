//! Monotone-widening comparison of a candidate lockfile against an approved baseline.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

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
    Safe,
    Narrowed,
    ReviewRequired,
}

impl DeltaVerdict {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Narrowed => "narrowed",
            Self::ReviewRequired => "review_required",
        }
    }
}

/// Explained change to one path or law.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathDelta {
    pub path_id: String,
    pub review: Vec<String>,
    pub narrowed: Vec<String>,
    pub notes: Vec<String>,
    pub witnesses: Vec<String>,
}

impl PathDelta {
    fn new(path_id: &str) -> Self {
        Self {
            path_id: path_id.to_owned(),
            ..Self::default()
        }
    }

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
    pub baseline_digest: String,
    pub candidate_digest: String,
    pub changes: Vec<PathDelta>,
    pub advisories: Vec<String>,
}

impl DataPathDelta {
    #[must_use]
    pub fn verdict(&self) -> DeltaVerdict {
        self.changes
            .iter()
            .map(PathDelta::verdict)
            .max()
            .unwrap_or(DeltaVerdict::Safe)
    }

    #[must_use]
    pub fn requires_review(&self) -> bool {
        self.verdict() == DeltaVerdict::ReviewRequired
    }

    #[must_use]
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.changes
            .iter()
            .filter(|c| c.verdict() == DeltaVerdict::ReviewRequired)
            .flat_map(|c| {
                c.review
                    .iter()
                    .cloned()
                    .chain(c.witnesses.iter().map(|w| format!("witness: {w}")))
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

    #[must_use]
    pub fn to_json_value(&self) -> Value {
        json!({
            "format": DELTA_FORMAT,
            "verdict": self.verdict().as_str(),
            "requiresReview": self.requires_review(),
            "baselineDigest": self.baseline_digest,
            "candidateDigest": self.candidate_digest,
            "changes": self.changes.iter().map(PathDelta::to_json_value).collect::<Vec<_>>(),
            "advisories": self.advisories,
            "diagnostics": self.diagnostics().iter().map(Diagnostic::to_json).collect::<Vec<_>>(),
        })
    }
}

fn has_str(set: &BTreeSet<&str>, key: &str) -> bool {
    set.contains(key)
}

fn has_owned_str(set: &BTreeSet<String>, key: &str) -> bool {
    set.contains(key)
}

/// Compare `candidate` against the approved `baseline`.
#[must_use]
pub fn diff_data_path_lockfiles(
    baseline: &DataPathLockfile,
    candidate: &DataPathLockfile,
) -> DataPathDelta {
    let base_dig = baseline.digest();
    let cand_dig = candidate.digest();
    let mut changes = Vec::new();
    let mut ext_delta = PathDelta::new("extraction");
    for (side, lock, dig) in [
        ("baseline", baseline, &base_dig),
        ("candidate", candidate, &cand_dig),
    ] {
        for reason in &lock.incomplete {
            ext_delta.review.push(format!(
                "The {side} data-path extraction is incomplete, so safety is unknown: {reason}"
            ));
        }
        if let Err(error) = dig {
            ext_delta.review.push(format!(
                "The {side} lockfile has no canonical digest: {error}"
            ));
        }
    }
    if !ext_delta.is_empty() {
        changes.push(ext_delta);
    }
    let by_id: BTreeMap<&str, &DataPathEntry> =
        baseline.paths.iter().map(|e| (e.id.as_str(), e)).collect();
    let cand_ids: BTreeSet<&str> = candidate.paths.iter().map(|e| e.id.as_str()).collect();
    let mut renamed: BTreeMap<String, Vec<&DataPathEntry>> = BTreeMap::new();
    for entry in &baseline.paths {
        if !has_str(&cand_ids, entry.id.as_str()) {
            renamed.entry(entry.semantics()).or_default().push(entry);
        }
    }
    let mut writers: BTreeMap<&str, Vec<&DataPathEntry>> = BTreeMap::new();
    for entry in &candidate.paths {
        if entry.kind == PathKind::Write {
            writers.entry(entry.sink.as_str()).or_default().push(entry);
        }
    }
    for entry in &candidate.paths {
        let delta = match by_id.get(entry.id.as_str()) {
            Some(old) => compare_pair(old, entry, &writers),
            None => match renamed.get_mut(&entry.semantics()).and_then(Vec::pop) {
                Some(old) => {
                    let mut d = PathDelta::new(&entry.id);
                    d.notes.push(format!(
                        "`{}` renames `{}` with identical guards, grants and transforms",
                        entry.origin, old.origin
                    ));
                    d
                }
                None => new_path(entry, &writers),
            },
        };
        if !delta.is_empty() {
            changes.push(delta);
        }
    }
    for old in renamed.into_values().flatten() {
        let mut d = PathDelta::new(&old.id);
        d.narrowed.push(format!(
            "`{}` is no longer reachable via `{}`",
            old.sink, old.origin
        ));
        changes.push(d);
    }
    law_changes(baseline, candidate, &mut changes);
    DataPathDelta {
        baseline_digest: base_dig.unwrap_or_else(|e| format!("unavailable: {e}")),
        candidate_digest: cand_dig.unwrap_or_else(|e| format!("unavailable: {e}")),
        changes,
        advisories: candidate.advisories.clone(),
    }
}

type Writers<'a> = BTreeMap<&'a str, Vec<&'a DataPathEntry>>;

fn role_name(grant: &Grant) -> String {
    let clauses: Vec<String> = grant
        .roles
        .iter()
        .map(|c| {
            c.iter()
                .map(|r| format!("`{r}`"))
                .collect::<Vec<_>>()
                .join(" or ")
        })
        .collect();
    match clauses.as_slice() {
        [] => "Any caller".to_owned(),
        [only] => format!("Role {only}"),
        _ => {
            let shown: Vec<String> = clauses
                .iter()
                .map(|c| {
                    if c.contains(" or ") {
                        format!("({c})")
                    } else {
                        c.clone()
                    }
                })
                .collect();
            format!("Roles {}", shown.join(" and "))
        }
    }
}

fn reach(entry: &DataPathEntry, delta: &mut PathDelta, target: &str, via_sink: bool) {
    let roles: BTreeSet<String> = entry.grants.iter().map(role_name).collect();
    let via = if via_sink { &entry.sink } else { &entry.origin };
    if roles.is_empty() {
        let msg = if via_sink {
            format!(
                "`{target}` now flows into `{}` via `{}`",
                entry.sink, entry.origin
            )
        } else {
            format!(
                "`{target}` is now reachable via `{}` without any declared grant",
                entry.origin
            )
        };
        delta.review.push(msg);
    }
    for role in roles {
        delta
            .review
            .push(format!("{role} can now reach `{target}` via `{via}`"));
    }
}

fn new_path(entry: &DataPathEntry, writers: &Writers<'_>) -> PathDelta {
    let mut delta = PathDelta::new(&entry.id);
    reach(entry, &mut delta, &entry.sink, false);
    for source in entry.sources.iter().filter(|s| entry.is_marked(s)) {
        reach(entry, &mut delta, source, true);
    }
    for item in &entry.declassifications {
        delta.review.push(format!(
            "`{}` newly declassifies `{item}` on the way to `{}`",
            entry.origin, entry.sink
        ));
    }
    for edge in &entry.opaque {
        delta.review.push(format!(
            "New opaque edge on `{}` via `{}`: {edge}",
            entry.sink, entry.origin
        ));
    }
    for tr in &entry.transitions {
        resurrection(entry, tr, &mut delta);
    }
    split_to_bypass(entry, writers, &mut delta);
    delta
}

fn resurrection(entry: &DataPathEntry, tr: &str, delta: &mut PathDelta) {
    if let Some(shown) = tr.strip_suffix(TERMINAL_MARK) {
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
        .min_by_key(|ev| matches!(ev, LockEvidence::CheckedProof))
}

fn guard_kept(old: &str, new: &str) -> Option<LockEvidence> {
    if old == new {
        return Some(LockEvidence::StructuralIdentity);
    }
    let pair = |prefix: &str| Some((old.strip_prefix(prefix)?, new.strip_prefix(prefix)?));
    let (old_a, new_a) = if let Some((o, n)) = pair("refuse:") {
        (format!("not ({o})"), format!("not ({n})"))
    } else if let Some((o, n)) = pair("require:") {
        (format!("({o})"), format!("({n})"))
    } else {
        return None;
    };
    match check_law_weakening(&old_a, &new_a, &[]).verdict {
        LawLockVerdict::Kept { evidence } => Some(evidence),
        LawLockVerdict::Weaker { .. } | LawLockVerdict::Unknown { .. } => None,
    }
}

fn compare_pair(old: &DataPathEntry, new: &DataPathEntry, writers: &Writers<'_>) -> PathDelta {
    let mut d = PathDelta::new(&new.id);
    grant_changes(old, new, &mut d);
    for a in new.sources.difference(&old.sources) {
        if new.kind == PathKind::Read && !new.is_marked(a) {
            d.notes.push(format!(
                "`{}` now exposes the unmarked field `{a}`",
                new.sink
            ));
        } else {
            reach(new, &mut d, a, true);
        }
    }
    for r in old.sources.difference(&new.sources) {
        d.narrowed
            .push(format!("`{r}` no longer flows into `{}`", new.sink));
    }
    guard_changes(old, new, &mut d);
    label_changes(old, new, &mut d);
    for a in new.control.difference(&old.control) {
        d.review.push(format!(
            "`{}` via `{}` now depends on `{a}` through a guard or filter (implicit flow)",
            new.sink, new.origin
        ));
    }
    for r in old.control.difference(&new.control) {
        d.narrowed
            .push(format!("`{}` no longer depends on `{r}`", new.sink));
    }
    for a in new.declassifications.difference(&old.declassifications) {
        d.review.push(format!(
            "`{}` newly declassifies `{a}` on the way to `{}`",
            new.origin, new.sink
        ));
    }
    for r in old.declassifications.difference(&new.declassifications) {
        d.narrowed
            .push(format!("`{}` no longer declassifies `{r}`", new.origin));
    }
    for a in new.transitions.difference(&old.transitions) {
        d.review.push(format!(
            "`{}` can now move `{}` along transition `{}`",
            new.origin,
            new.sink,
            a.trim_end_matches(TERMINAL_MARK)
        ));
        resurrection(new, a, &mut d);
    }
    for r in old.transitions.difference(&new.transitions) {
        d.narrowed.push(format!(
            "`{}` no longer fires transition `{}`",
            new.origin,
            r.trim_end_matches(TERMINAL_MARK)
        ));
    }
    for a in new.opaque.difference(&old.opaque) {
        d.review.push(format!(
            "New opaque edge on `{}` via `{}`: {a}",
            new.sink, new.origin
        ));
    }
    for r in old.opaque.difference(&new.opaque) {
        if matches!(new.kind, PathKind::Read | PathKind::View)
            && r.starts_with(super::extract::access::GENERIC_POLICY_PREFIX)
        {
            d.review.push(format!(
                "Removing generic governance from `{}` may restore fallback access: {r}",
                new.sink
            ));
        } else {
            d.narrowed
                .push(format!("Opaque edge on `{}` is gone: {r}", new.sink));
        }
    }
    if old.transform != new.transform {
        if new.is_sensitive() {
            d.review.push(format!(
                "The transform feeding `{}` via `{}` changed on a sensitive path",
                new.sink, new.origin
            ));
        } else {
            d.notes.push(format!(
                "The transform feeding `{}` changed on a non-sensitive path",
                new.sink
            ));
        }
    }
    if !d.review.is_empty() {
        split_to_bypass(new, writers, &mut d);
    }
    d
}

fn covered(grant: &Grant, by: &BTreeSet<Grant>) -> bool {
    by.iter().any(|o| o.covers(grant))
}

fn grant_changes(old: &DataPathEntry, new: &DataPathEntry, delta: &mut PathDelta) {
    for g in &new.grants {
        if covered(g, &old.grants) {
            continue;
        }
        let terms = if g.conditions.is_empty() {
            String::new()
        } else {
            let shown: Vec<&str> = g.conditions.iter().map(String::as_str).collect();
            format!(" under only [{}]", shown.join(", "))
        };
        delta.review.push(format!(
            "{} can now reach `{}` via `{}`{terms}",
            role_name(g),
            new.sink,
            new.origin
        ));
    }
    for g in &old.grants {
        if !covered(g, &new.grants) {
            delta.narrowed.push(format!(
                "{} can no longer reach `{}` via `{}` on the same terms",
                role_name(g),
                new.sink,
                new.origin
            ));
        }
    }
}

fn guard_changes(old: &DataPathEntry, new: &DataPathEntry, delta: &mut PathDelta) {
    for r in old.guards.difference(&new.guards) {
        if let Some(ev) = guard_kept_by_any(r, &new.guards) {
            let lbl = match ev {
                LockEvidence::CheckedProof => "checked proof",
                LockEvidence::StructuralIdentity => "structural",
            };
            delta.narrowed.push(format!(
                "Guard `{r}` on `{}` is kept or strengthened ({lbl})",
                new.sink
            ));
        } else {
            delta.review.push(format!(
                "Guard `{r}` no longer protects `{}` via `{}`",
                new.sink, new.origin
            ));
        }
    }
    for a in new.guards.difference(&old.guards) {
        delta
            .narrowed
            .push(format!("Guard `{a}` now protects `{}`", new.sink));
    }
}

fn label_changes(old: &DataPathEntry, new: &DataPathEntry, delta: &mut PathDelta) {
    for r in old.markings.difference(&new.markings) {
        let (field, marking) = r.split_once(':').unwrap_or((r.as_str(), ""));
        if has_owned_str(&new.sources, field) || new.sink == field || new.kind == PathKind::Read {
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
    for a in new.markings.difference(&old.markings) {
        delta
            .narrowed
            .push(format!("`{a}` now labels `{}`", new.sink));
    }
    for r in old.laws.difference(&new.laws) {
        delta
            .review
            .push(format!("Law `{r}` no longer governs `{}`", new.sink));
    }
    for a in new.laws.difference(&old.laws) {
        delta
            .narrowed
            .push(format!("Law `{a}` now governs `{}`", new.sink));
    }
}

fn law_changes(
    baseline: &DataPathLockfile,
    candidate: &DataPathLockfile,
    changes: &mut Vec<PathDelta>,
) {
    for entry in check_law_set_lock(&baseline.laws, &candidate.laws).entries {
        let id = entry.law_id;
        let mut d = PathDelta::new(&format!("law:{id}"));
        match entry.status {
            LawSetEntryStatus::Kept {
                evidence: LockEvidence::StructuralIdentity,
            } => continue,
            LawSetEntryStatus::Kept {
                evidence: LockEvidence::CheckedProof,
            } => {
                d.narrowed.push(format!(
                    "Law `{id}` is kept or strengthened (checked proof)"
                ));
            }
            LawSetEntryStatus::Added => d.narrowed.push(format!("Law `{id}` was added")),
            LawSetEntryStatus::Removed => d.review.push(format!("Law `{id}` was removed")),
            LawSetEntryStatus::Weaker {
                counterexample,
                runtime_confirmed,
            } => {
                d.review.push(format!(
                    "Law `{id}` was weakened: the candidate admits a state the baseline refused"
                ));
                let shown: Vec<String> = counterexample
                    .iter()
                    .map(|(k, v)| format!("{k} = {v}"))
                    .collect();
                let ev = if runtime_confirmed {
                    "runtime-confirmed"
                } else {
                    "solver-only"
                };
                d.witnesses.push(format!(
                    "Counterexample for `{id}` ({ev}): {}",
                    shown.join(", ")
                ));
            }
            LawSetEntryStatus::Unknown { reason } => {
                d.review.push(format!(
                    "Law `{id}` changed and could not be proven safe: {reason}"
                ));
            }
        }
        changes.push(d);
    }
}
