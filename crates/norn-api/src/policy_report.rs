use std::collections::{BTreeMap, BTreeSet};

use norn_cell::Model;
use norn_ir::ArtifactEnvelope;
use norn_ir::access::{AccessCondition, AccessRule};
use norn_kernel::authz::ScopeKey;

use super::actions;
use crate::authz::ReadCapability;
use crate::declared_reads::{
    DeclaredReads, READ_ACTION, ReadCaller, ReadStage, has_read_or_slice_action,
    read_capability_name,
};
use crate::kernel_set::AccessFinding;

type NamedRule = (String, AccessRule);

struct Probe<'a> {
    model: &'a Model,
    reads: DeclaredReads,
    scope: ScopeKey,
}

pub(crate) fn scopes_reads(artifacts: &[ArtifactEnvelope]) -> bool {
    !actions::scoped_reads(artifacts).is_empty()
}

pub(crate) fn access_report(
    model: &Model,
    artifacts: &[ArtifactEnvelope],
) -> Result<BTreeSet<(AccessFinding, String)>, String> {
    let name = || Some("check".to_owned());
    let probe = Probe {
        model,
        reads: DeclaredReads::compile_model(model, artifacts)?,
        scope: ScopeKey {
            org: "check".to_owned(),
            tenant: name(),
            workspace: name(),
            environment: name(),
            business_unit: name(),
        },
    };
    let grants = probe.unusable_grants(&actions::unconfined_rules(model, artifacts));
    let reads = probe.reads_of_every_record(artifacts);
    let named = |finding, found: Vec<String>| found.into_iter().map(move |text| (finding, text));
    Ok(named(AccessFinding::UnusableGrant, grants)
        .chain(named(AccessFinding::ReadsEveryRecord, reads))
        .collect())
}

fn listed<'a>(items: impl IntoIterator<Item = &'a str>, joint: &str) -> String {
    let mut seen = BTreeSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(*item))
        .collect::<Vec<_>>()
        .join(joint)
}

fn limited_fields(rule: &AccessRule) -> impl Iterator<Item = &str> {
    rule.all_of.iter().filter_map(|condition| match condition {
        AccessCondition::Resource(resource) => Some(resource.name.as_str()),
        AccessCondition::Role(_)
        | AccessCondition::Rel(_)
        | AccessCondition::Context(_)
        | AccessCondition::Marking(_)
        | AccessCondition::Entitlement(_) => None,
    })
}

impl Probe<'_> {
    fn permits(&self, slice: bool, role: &str, object_type: &str, stage: ReadStage<'_>) -> bool {
        let (roles, attributes) = ([role.to_owned()], BTreeMap::new());
        let caller = ReadCaller {
            subject_id: "check",
            roles: &roles,
            actor_kind: "user",
            attributes: &attributes,
            verified: true,
        };
        let target = (object_type, object_type, &self.scope);
        let capability = read_capability_name(ReadCapability::Values);
        if slice {
            self.reads
                .permits_slice(&caller, Some(&self.scope), target, capability, stage)
        } else {
            self.reads
                .permits(&caller, Some(&self.scope), target, capability, stage)
        }
    }

    fn unusable_grants(&self, rules: &[NamedRule]) -> Vec<String> {
        let mut found = Vec::new();
        for (policy_id, rule) in rules {
            let object_type = rule.resource_type.as_str();
            if !self.reads.is_caller_scoped(object_type) {
                continue;
            }
            for role in rule.roles() {
                if !self.permits(true, role, object_type, ReadStage::Collection) {
                    found.push(format!(
                        "rule {} of {policy_id} lets role {role:?} run {} on {object_type}, and role {role:?} can read none of its records, so it can change none of them unless the person also holds a role that reads them",
                        rule.rule_id,
                        rule.actions.join(", ")
                    ));
                }
            }
        }
        found
    }

    fn within(&self, object_type: &str, ancestor: &str) -> bool {
        object_type == ancestor || self.model.is_a(object_type, ancestor)
    }

    fn sees_every(&self, role: &str, object_type: &str) -> bool {
        self.model.object_types().any(|concrete| {
            let concrete = concrete.name.as_str();
            self.within(concrete, object_type)
                && self.reads.is_caller_scoped(concrete)
                && self.permits(false, role, concrete, ReadStage::Row(&BTreeMap::new()))
        })
    }

    fn reads_of_every_record(&self, artifacts: &[ArtifactEnvelope]) -> Vec<String> {
        let (limits, plain): (Vec<NamedRule>, Vec<NamedRule>) = actions::access_policies(artifacts)
            .flat_map(|(_, access)| {
                let policy_id = access.policy_id;
                access
                    .rules
                    .into_iter()
                    .map(move |rule| (policy_id.clone(), rule))
            })
            .filter(|(_, rule)| has_read_or_slice_action(&rule.actions))
            .partition(|(_, rule)| rule.scopes_rows());
        let mut found = Vec::new();
        for (policy_id, rule) in &plain {
            if !rule.actions.iter().any(|action| action == READ_ACTION) {
                continue;
            }
            let wide = rule.resource_type.as_str();
            let mut limited: BTreeMap<&str, Vec<&NamedRule>> = BTreeMap::new();
            for limit in &limits {
                let narrow = limit.1.resource_type.as_str();
                if self.within(wide, narrow) {
                    limited.entry(wide).or_default().push(limit);
                } else if self.within(narrow, wide) {
                    limited.entry(narrow).or_default().push(limit);
                }
            }
            for (object_type, limits) in limited {
                let fields = listed(
                    limits.iter().flat_map(|(_, limit)| limited_fields(limit)),
                    " and ",
                );
                let every = if fields.is_empty() { "record" } else { &fields };
                let sources: Vec<String> = limits
                    .iter()
                    .map(|(policy, limit)| {
                        let roles = listed(limit.roles(), ", ");
                        format!("rule {} of {policy} limits {roles}", limit.rule_id)
                    })
                    .collect();
                for role in rule
                    .roles()
                    .filter(|role| self.sees_every(role, object_type))
                {
                    found.push(format!(
                        "{role} can see every {every} of {object_type}: rule {} of {policy_id} has no condition on the record, while {}",
                        rule.rule_id,
                        sources.join(", ")
                    ));
                }
            }
        }
        found
    }
}
