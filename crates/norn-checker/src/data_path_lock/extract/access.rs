//! Access gates for direct disclosure and internal action consumption.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{AccessCondition, AccessRule, READ_ACTION, SLICE_READ_ACTION};
use norn_ir::{ActionRoot, JsonValue, SliceReadPolicy};

use crate::red_team::v2_json_str;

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

pub(in crate::data_path_lock) const GENERIC_POLICY_PREFIX: &str = "access policy `";

pub(super) fn generic_edge(policy: &norn_ir::AccessIr, paths: &mut Paths) -> Option<String> {
    if policy.generic_rules.is_empty() {
        return None;
    }
    match canonical_text(norn_canonical::canonical_json_of(&policy.generic_rules)) {
        Ok(text) => Some(format!(
            "{GENERIC_POLICY_PREFIX}{}` expands generic rules sha256:{}",
            policy.policy_id,
            sha256_hex(&text)
        )),
        Err(error) => {
            paths
                .incomplete
                .insert(format!("generic rules of `{}`: {error}", policy.policy_id));
            None
        }
    }
}

impl<'a> Index<'a> {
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
        self.lineage_gate(ty, |s| &s.direct)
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
            .chain(subjects.filter(|n| *n != ty))
            .filter_map(|s| self.reads.get(s))
            .map(select);
        let Some(first) = gates.next() else {
            return BTreeSet::from([Grant::ungoverned()]);
        };
        gates.fold(first.clone(), |g, next| conjoin(&g, next))
    }

    fn full_gate(&self, ty: &str) -> BTreeSet<Grant> {
        let gate = |n| self.lineage_gate(n, |s| &s.full);
        self.readers
            .get(ty)
            .into_iter()
            .flatten()
            .filter(|n| **n != ty)
            .fold(gate(ty), |all, n| conjoin(&all, &gate(n)))
    }

    pub(super) fn stored_sources(&self, name: &str, entry: &mut DataPathEntry) {
        if let Some(sources) = self.stored.get(name) {
            entry.sources.clone_from(sources);
        }
    }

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
                .position(|b| v2_json_str(b, "mode") == Some(mode))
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
            entry.grants = conjoin(&common.grants, &self.lineage_gate(ty, |s| &s.slice));
            entry.opaque.clone_from(&self.generic);
            self.stored_sources(ty, &mut entry);
            "point".clone_into(&mut entry.transform);
            emit(self, ty, entry, paths);
        }
    }

    pub(super) fn action_reads(&self, action: &ActionRoot, common: &Common, paths: &mut Paths) {
        let mut types = BTreeMap::new();
        for s in &action.slice {
            *types.entry(s.object_type.as_str()).or_default() |= s.is_list();
        }
        for a in &action.aggregates {
            types.insert(a.object_type.as_str(), true);
        }
        for (ty, multi) in types {
            let explicit = action.slice_read_policy == SliceReadPolicy::ExplicitGrant;
            let mut gate = common.grants.clone();
            if explicit {
                let read = if multi {
                    self.full_gate(ty)
                } else {
                    self.lineage_gate(ty, |s| &s.slice)
                };
                gate = conjoin(&gate, &read);
            }
            for concrete in std::iter::once(ty).chain(
                self.readers
                    .get(ty)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|n| *n != ty),
            ) {
                let mut entry = DataPathEntry::new(
                    PathKind::Read,
                    &action.action_id,
                    &format!("slice:{ty}:{concrete}"),
                );
                entry.opaque.clone_from(&common.opaque);
                entry.grants = if explicit && !multi && concrete != ty {
                    conjoin(&gate, &self.lineage_gate(concrete, |s| &s.slice))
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
        Err(e) => {
            paths
                .incomplete
                .insert(format!("access rule `{}` scope: {e}", rule.rule_id));
        }
    }
    let mut roles = BTreeSet::new();
    for cond in &rule.all_of {
        if let AccessCondition::Role(role) = cond {
            if role.any_of.is_empty() {
                return None;
            }
            roles.insert(role.any_of.iter().cloned().collect());
            continue;
        }
        match canonical_text(norn_canonical::canonical_json_of(cond)) {
            Ok(text) => {
                conditions.insert(text);
            }
            Err(e) => {
                paths
                    .incomplete
                    .insert(format!("access rule `{}` condition: {e}", rule.rule_id));
            }
        }
    }
    Some(Grant { roles, conditions })
}
