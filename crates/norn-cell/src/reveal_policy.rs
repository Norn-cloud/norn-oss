//! Indexed `norn.reveal` rule lookup for marking migration preflight checks.

use std::collections::{BTreeMap, BTreeSet};

use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::system::{LINK_MARKINGS, MARKING_CURRENT, MARKING_SNAPSHOT, MARKING_VERSION};

/// The normalized `norn.reveal` rules of every `AccessIR` policy in one
/// artifact set, indexed once by marking id (without their rule ids, so a
/// renamed rule is the same rule). Each serialized rule string is stored once
/// and referenced by integer index to avoid quadratic cloning across `anyOf`
/// marking lists.
pub(crate) struct RevealRuleIndex {
    /// Interned normalized serialized rule strings.
    rules: Vec<String>,
    /// Owning policy `artifact_id`s for each interned rule index.
    rule_policies: Vec<BTreeSet<String>>,
    /// Lookup from normalized serialized rule string to its interned index.
    rule_ids: BTreeMap<String, usize>,
    /// Indices of rules with no `Marking` condition; they apply to every declared marking.
    unscoped: BTreeSet<usize>,
    /// Indices of rules constrained by one or more `Marking` conditions, keyed by marking id.
    by_marking: BTreeMap<String, BTreeSet<usize>>,
}

impl RevealRuleIndex {
    pub(crate) fn from_artifacts(
        artifacts: &[norn_ir::ArtifactEnvelope],
    ) -> Result<Self, CellError> {
        let mut rules = Vec::new();
        let mut rule_policies = Vec::<BTreeSet<String>>::new();
        let mut rule_ids = BTreeMap::<String, usize>::new();
        let mut unscoped = BTreeSet::new();
        let mut by_marking = BTreeMap::<String, BTreeSet<usize>>::new();
        for artifact in artifacts {
            let Ok(mut decoded) = norn_ir::access::decode_policy_reveal_rules(artifact) else {
                continue;
            };
            if let Ok(declassify) = norn_ir::access::decode_policy_declassify_rules(artifact) {
                decoded.extend(declassify);
            }
            for mut rule in decoded {
                let mut scoped_markings: Option<BTreeSet<String>> = None;
                for condition in &rule.all_of {
                    match condition {
                        norn_ir::access::AccessCondition::Marking(marking_condition) => {
                            let ids: BTreeSet<String> = marking_condition
                                .any_of
                                .iter()
                                .map(|id| id.as_str().to_owned())
                                .collect();
                            scoped_markings = Some(match scoped_markings {
                                None => ids,
                                Some(existing) => existing.intersection(&ids).cloned().collect(),
                            });
                        }
                        norn_ir::access::AccessCondition::Role(_)
                        | norn_ir::access::AccessCondition::Rel(_)
                        | norn_ir::access::AccessCondition::Context(_)
                        | norn_ir::access::AccessCondition::Resource(_)
                        | norn_ir::access::AccessCondition::Entitlement(_) => {}
                    }
                }
                if matches!(&scoped_markings, Some(markings) if markings.is_empty()) {
                    continue;
                }
                rule.rule_id.clear();
                let serialized = serde_json::to_string(&rule).map_err(CellError::Json)?;
                let rule_id = match rule_ids.entry(serialized) {
                    std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        let next_id = rules.len();
                        rules.push(entry.key().clone());
                        rule_policies.push(BTreeSet::new());
                        entry.insert(next_id);
                        next_id
                    }
                };
                if let Some(policies) = rule_policies.get_mut(rule_id) {
                    policies.insert(artifact.artifact_id.clone());
                }
                match scoped_markings {
                    None => {
                        unscoped.insert(rule_id);
                    }
                    Some(markings) => {
                        for marking in markings {
                            by_marking.entry(marking).or_default().insert(rule_id);
                        }
                    }
                }
            }
        }
        Ok(Self {
            rules,
            rule_policies,
            rule_ids,
            unscoped,
            by_marking,
        })
    }

    fn contains(&self, marking: &str, rule: &str) -> bool {
        self.rule_ids.get(rule).is_some_and(|rule_id| {
            self.unscoped.contains(rule_id)
                || self
                    .by_marking
                    .get(marking)
                    .is_some_and(|ids| ids.contains(rule_id))
        })
    }
}

fn all_policies_are_new(policies: &BTreeSet<String>, prev_policy_ids: &BTreeSet<&str>) -> bool {
    !policies.is_empty()
        && policies
            .iter()
            .all(|policy_id| !prev_policy_ids.contains(policy_id.as_str()))
}

fn row_carries_marking(raw: &str, marking_id: &str) -> bool {
    let Ok(labels) = serde_json::from_str::<Vec<String>>(raw) else {
        return true;
    };
    labels.iter().any(|label| label == marking_id)
}

impl RevealRuleIndex {
    fn is_widened_disallowed(
        &self,
        before: &Self,
        marking: &str,
        prev_policy_ids: &BTreeSet<&str>,
        allow_additive_new_policies: bool,
        rule_id: usize,
    ) -> Option<&str> {
        let rule = self.rules.get(rule_id)?.as_str();
        if before.contains(marking, rule) {
            return None;
        }
        let all_new_policies = self
            .rule_policies
            .get(rule_id)
            .is_some_and(|policies| all_policies_are_new(policies, prev_policy_ids));
        (!(allow_additive_new_policies && all_new_policies)).then_some(rule)
    }

    /// The lexicographically smallest disallowed rule in `self` applicable to
    /// `marking` that is not present in `before` for `marking`. When
    /// `allow_additive_new_policies` is `true`, a newly introduced rule is
    /// admitted ONLY if every policy artifact declaring it is absent from
    /// `prev_policy_ids`.
    pub(crate) fn first_disallowed_widening<'a>(
        &'a self,
        before: &Self,
        marking: &str,
        prev_policy_ids: &BTreeSet<&str>,
        allow_additive_new_policies: bool,
    ) -> Option<&'a str> {
        self.unscoped
            .iter()
            .chain(self.by_marking.get(marking).into_iter().flatten())
            .filter_map(|&rule_id| {
                self.is_widened_disallowed(
                    before,
                    marking,
                    prev_policy_ids,
                    allow_additive_new_policies,
                    rule_id,
                )
            })
            .min()
    }
}

/// Whether any committed fact version, current marking slot, or classified
/// link carries `marking_id`. Fails closed (`Ok(true)`) on unreadable marking
/// payloads or snapshot non-empty drift.
pub(crate) fn has_retained_marking_data<E: SqlEngine>(
    engine: &E,
    marking_id: &str,
) -> Result<bool, CellError> {
    let mut any_nonempty_row = false;
    for table in [MARKING_CURRENT, MARKING_VERSION, LINK_MARKINGS] {
        let rows = engine.query(
            &format!("SELECT DISTINCT \"markings\" FROM \"{table}\" WHERE \"markings\" != '[]'"),
            params![],
        )?;
        for values in rows {
            if table != LINK_MARKINGS {
                any_nonempty_row = true;
            }
            let row = SqlRow(values);
            let raw: String = row.get(0)?;
            if row_carries_marking(&raw, marking_id) {
                return Ok(true);
            }
        }
    }
    if !any_nonempty_row {
        let snapshot_nonempty: Option<i64> = engine.query_optional(
            &format!("SELECT 1 FROM \"{MARKING_SNAPSHOT}\" WHERE \"nonempty_slots\" > 0 LIMIT 1"),
            params![],
            |row| row.get(0),
        )?;
        if snapshot_nonempty.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Refuse mask-policy weakenings and in-place reveal-policy widenings on
/// already-declared markings. A newly introduced `norn.reveal` rule on a
/// declared marking is admitted ONLY when zero retained facts carry that
/// marking AND every policy artifact introducing the rule is brand-new
/// (absent from the previous active definition set).
pub(crate) fn preflight_mask_policy_changes<E: SqlEngine>(
    engine: &E,
    previous: Option<&str>,
    candidate: &str,
) -> Result<(), CellError> {
    let Some(previous) = previous else {
        return Ok(());
    };
    let previous_artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(previous).map_err(CellError::Json)?;
    let candidate_artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(candidate).map_err(CellError::Json)?;
    let old = norn_checker::marking_catalog_from_artifacts(&previous_artifacts);
    let new = norn_checker::marking_catalog_from_artifacts(&candidate_artifacts);
    let prev_policy_ids: BTreeSet<&str> = previous_artifacts
        .iter()
        .filter(|artifact| artifact.kind() == norn_ir::ArtifactKind::Policy)
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    let mut reveal_indexes: Option<(RevealRuleIndex, RevealRuleIndex)> = None;
    for (id, marking) in old {
        let weakens = new
            .get(&id)
            .is_none_or(|candidate| marking.mask.weakened_by(&candidate.mask));
        if weakens {
            return Err(CellError::DefinitionMigrationRefused(format!(
                "install removes or weakens mask policy for `{}`; declassify the exact fact versions instead",
                id.as_str()
            )));
        }
        if reveal_indexes.is_none() {
            reveal_indexes = Some((
                RevealRuleIndex::from_artifacts(&previous_artifacts)?,
                RevealRuleIndex::from_artifacts(&candidate_artifacts)?,
            ));
        }
        if let Some((before, after)) = &reveal_indexes {
            let allow_additive = !has_retained_marking_data(engine, id.as_str())?;
            if let Some(rule) = after.first_disallowed_widening(
                before,
                id.as_str(),
                &prev_policy_ids,
                allow_additive,
            ) {
                return Err(CellError::DefinitionMigrationRefused(format!(
                    "install widens who may reveal `{}` (rule {rule}); reveal grants on a declared marking are never widened in place",
                    id.as_str()
                )));
            }
        }
    }
    Ok(())
}
