//! Access gates for direct disclosure and internal action consumption.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{AccessCondition, AccessRule, READ_ACTION, SLICE_READ_ACTION};
use norn_ir::{ActionRoot, JsonValue, SliceReadPolicy};

use crate::red_team::{self, v2_json_str};

use super::{
    Common, DataPathEntry, Grant, Index, PathKind, Paths, canonical_text, emit, sha256_hex,
};

pub(super) struct Policy<'a> {
    pub(super) actions: BTreeMap<&'a str, BTreeSet<Grant>>,
    pub(super) generic: Option<String>,
}

#[derive(Default)]
pub(super) struct ReadGrants {
    direct: BTreeSet<Grant>,
    slice: BTreeSet<Grant>,
    full: BTreeSet<Grant>,
}

/// Removing this opaque governance can restore fallback grants on reads and views.
pub(in crate::data_path_lock) const GENERIC_POLICY_PREFIX: &str = "access policy `";

pub(super) fn generic_edge(policy: &norn_ir::AccessIr, paths: &mut Paths) -> Option<String> {
    if policy.generic_rules.is_empty() {
        return None;
    }
    let id = &policy.policy_id;
    match canonical_text(norn_canonical::canonical_json_of(&policy.generic_rules)) {
        Ok(text) => Some(format!(
            "{GENERIC_POLICY_PREFIX}{id}` expands generic rules sha256:{}",
            sha256_hex(&text)
        )),
        Err(error) => {
            paths
                .incomplete
                .insert(format!("generic rules of `{id}`: {error}"));
            None
        }
    }
}

impl<'a> Index<'a> {
    /// Even a slice-only or impossible rule suppresses the direct default.
    pub(super) fn add_read(&mut self, rule: &'a AccessRule, grant: Option<&Grant>) {
        let unconditional = !rule.all_of.iter().any(AccessCondition::reads_row);
        for action in &rule.actions {
            if action != READ_ACTION && action != SLICE_READ_ACTION {
                continue;
            }
            let sets = self.reads.entry(rule.resource_type.as_str()).or_default();
            if action == READ_ACTION {
                sets.direct.extend(grant.cloned());
            }
            sets.slice.extend(grant.cloned());
            if unconditional {
                sets.full.extend(grant.cloned());
            }
        }
    }

    pub(super) fn action_grants(&self, action: &ActionRoot, common: &mut Common) {
        let Some(access) = &action.access else {
            common.grants.insert(Grant::ungoverned());
            return;
        };
        let Some(policy) = self
            .set
            .policy_artifacts
            .get(&access.artifact_id)
            .and_then(|id| self.policies.get(id.as_str()))
        else {
            return;
        };
        common.opaque.extend(policy.generic.iter().cloned());
        if let Some(grants) = policy.actions.get(action.action_id.as_str()) {
            common.grants.extend(grants.iter().cloned());
        }
    }

    pub(super) fn direct_gate(&self, ty: &str) -> BTreeSet<Grant> {
        self.lineage_gate(ty, |sets| &sets.direct)
    }

    fn lineage_gate(
        &self,
        ty: &str,
        select: fn(&ReadGrants) -> &BTreeSet<Grant>,
    ) -> BTreeSet<Grant> {
        let subjects = self
            .lineages
            .get(ty)
            .into_iter()
            .flatten()
            .map(String::as_str);
        let mut gates = std::iter::once(ty)
            .chain(subjects.filter(|name| *name != ty))
            .filter_map(|subject| self.reads.get(subject))
            .map(select);
        let Some(first) = gates.next() else {
            return BTreeSet::from([Grant::ungoverned()]);
        };
        gates.fold(first.clone(), |gate, grants| conjoin(&gate, grants))
    }

    /// A multi-row request needs unconditional access to every possible subtype.
    fn full_gate(&self, ty: &str) -> BTreeSet<Grant> {
        let gate = |name| self.lineage_gate(name, |sets| &sets.full);
        self.readers
            .get(ty)
            .into_iter()
            .flatten()
            .filter(|name| **name != ty)
            .fold(gate(ty), |all, name| conjoin(&all, &gate(name)))
    }

    pub(super) fn stored_sources(&self, name: &str, entry: &mut DataPathEntry) {
        if let Some(def) = self.set.object_types.get(name) {
            entry.sources = red_team::effective_object_properties(self.set, def)
                .into_iter()
                .map(|property| format!("{name}.{}", property.id.as_str()))
                .collect();
        }
    }

    /// The kernel checks the primary binding as the action target. Other
    /// existing rows always use explicit slice authority, even on a default action.
    pub(super) fn binding_reads(
        &self,
        action: &ActionRoot,
        bindings: &[JsonValue],
        common: &Common,
        paths: &mut Paths,
    ) {
        let primary = ["consume", "pin", "produce"].into_iter().find_map(|mode| {
            bindings
                .iter()
                .position(|binding| v2_json_str(binding, "mode") == Some(mode))
        });
        for (i, binding) in bindings.iter().enumerate() {
            if Some(i) == primary {
                continue;
            }
            let Some(ty) = v2_json_str(binding, "objectType") else {
                paths
                    .incomplete
                    .insert(format!("missing binding type in `{}`", action.action_id));
                continue;
            };
            let mut entry =
                DataPathEntry::new(PathKind::Read, &action.action_id, &format!("binding:{ty}"));
            entry.grants = conjoin(&common.grants, &self.lineage_gate(ty, |sets| &sets.slice));
            entry.opaque.clone_from(&self.generic);
            self.stored_sources(ty, &mut entry);
            "point".clone_into(&mut entry.transform);
            emit(self, ty, entry, paths);
        }
    }

    /// Match `ActionReadTypeAuthzRequest::is_multi_row` per declared type.
    pub(super) fn action_reads(&self, action: &ActionRoot, common: &Common, paths: &mut Paths) {
        let mut types = BTreeMap::new();
        for slice in &action.slice {
            *types.entry(slice.object_type.as_str()).or_default() |= slice.is_list();
        }
        for aggregate in &action.aggregates {
            types.insert(aggregate.object_type.as_str(), true);
        }
        for (ty, multi) in types {
            let explicit = action.slice_read_policy == SliceReadPolicy::ExplicitGrant;
            let mut gate = common.grants.clone();
            if explicit {
                let read = if multi {
                    self.full_gate(ty)
                } else {
                    self.lineage_gate(ty, |sets| &sets.slice)
                };
                gate = conjoin(&gate, &read);
            }
            for concrete in std::iter::once(ty).chain(
                self.readers
                    .get(ty)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|name| *name != ty),
            ) {
                let sink = format!("slice:{ty}:{concrete}");
                let mut entry = DataPathEntry::new(PathKind::Read, &action.action_id, &sink);
                entry.opaque.clone_from(&common.opaque);
                entry.grants = if explicit && !multi && concrete != ty {
                    conjoin(&gate, &self.lineage_gate(concrete, |sets| &sets.slice))
                } else {
                    gate.clone()
                };
                if explicit {
                    entry.opaque.extend(self.generic.iter().cloned());
                }
                self.stored_sources(concrete, &mut entry);
                if multi { "collection" } else { "point" }.clone_into(&mut entry.transform);
                emit(self, concrete, entry, paths);
            }
        }
    }
}

fn conjoin(left: &BTreeSet<Grant>, right: &BTreeSet<Grant>) -> BTreeSet<Grant> {
    left.iter()
        .flat_map(|one| right.iter().map(|other| one.and(other)))
        .collect()
}

pub(super) fn rule_grant(rule: &AccessRule, paths: &mut Paths) -> Option<Grant> {
    let mut conditions =
        BTreeSet::from([format!("resourceType = {}", rule.resource_type.as_str())]);
    match canonical_text(norn_canonical::canonical_json_of(&rule.scope)) {
        Ok(text) => {
            conditions.insert(format!("scope = {text}"));
        }
        Err(error) => {
            paths
                .incomplete
                .insert(format!("access rule `{}` scope: {error}", rule.rule_id));
        }
    }
    let mut roles = BTreeSet::new();
    for condition in &rule.all_of {
        if let AccessCondition::Role(role) = condition {
            if role.any_of.is_empty() {
                return None;
            }
            roles.insert(role.any_of.iter().cloned().collect());
            continue;
        }
        match canonical_text(norn_canonical::canonical_json_of(condition)) {
            Ok(text) => {
                conditions.insert(text);
            }
            Err(error) => {
                paths
                    .incomplete
                    .insert(format!("access rule `{}` condition: {error}", rule.rule_id));
            }
        }
    }
    Some(Grant { roles, conditions })
}
