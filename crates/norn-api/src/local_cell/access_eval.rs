//! Fail-closed `AccessIR` policy snapshot and rule evaluator for [`super::LocalCell`].
//!
//! Never drops or ignores any `AccessRule` constraint: enforces `resource_type`,
//! mandatory and optional `scope` dimensions, `role` predicates, and literal
//! `resource` property predicates against kernel target values, while failing
//! closed on predicates without a trusted witness. Resource-side ontology
//! relations use typed principal identities and committed links; unsupported
//! relation hosts, context, markings and entitlement witnesses deny.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{
    AccessCondition, AccessLiteral, AccessRule, PolicyRoot, READ_ACTION, ResourceCompareOp,
    ResourceOperand, SLICE_READ_ACTION, ScopeDimension,
};
use norn_ir::{ActionRoot, ArtifactKind, RuntimeObject, RuntimeValue};

use crate::authz::read_denied;
use crate::kernel_set;
use crate::refusal::{Refusal, codes};
use crate::scope::CellScope;

use super::policy::LocalActor;

/// Evaluation stage distinguishing pre-storage host checks from kernel target callbacks.
pub(super) enum EvalStage<'a> {
    PreStorage {
        scope: &'a CellScope,
    },
    ReadCollection {
        scope: &'a CellScope,
        target_type: &'a str,
        /// Direct reads have a committed per-row relation resolver. Action
        /// reads currently have none, so must refuse before loading a slice.
        defer_relations: bool,
    },
    Read {
        scope: &'a CellScope,
        target_type: &'a str,
        target_values: Option<&'a RuntimeObject>,
        relations: Option<&'a BTreeSet<String>>,
    },
    Kernel {
        cell_scope: &'a CellScope,
        request_scope: &'a BTreeMap<String, String>,
        target_type: &'a str,
        target_values: Option<&'a RuntimeObject>,
    },
}

#[derive(Debug, Clone)]
struct PolicyRule {
    #[cfg(feature = "scenario-harness")]
    policy_id: String,
    rule: AccessRule,
}

impl std::ops::Deref for PolicyRule {
    type Target = AccessRule;

    fn deref(&self) -> &AccessRule {
        &self.rule
    }
}

#[cfg(feature = "scenario-harness")]
fn record_match(rule: &PolicyRule, stage: &EvalStage<'_>) {
    use super::explore_trace::{AuthzTrace, record};
    record(|| {
        let conditions = rule
            .all_of
            .iter()
            .filter_map(|condition| match condition {
                AccessCondition::Role(_) => Some("role"),
                AccessCondition::Resource(_)
                    if matches!(stage, EvalStage::Read { .. } | EvalStage::Kernel { .. }) =>
                {
                    Some("resource")
                }
                AccessCondition::Rel(_) if matches!(stage, EvalStage::Read { .. }) => Some("rel"),
                AccessCondition::Resource(_)
                | AccessCondition::Rel(_)
                | AccessCondition::Context(_)
                | AccessCondition::Marking(_)
                | AccessCondition::Entitlement(_) => None,
            })
            .chain(std::iter::once("scope"))
            .collect();
        AuthzTrace::Matched {
            policy_id: rule.policy_id.clone(),
            rule_id: rule.rule_id.clone(),
            conditions,
        }
    });
}

#[cfg(feature = "scenario-harness")]
fn record_rule_denied(rule: &PolicyRule, reason: &'static str) {
    use super::explore_trace::{AuthzTrace, record};
    record(|| AuthzTrace::RuleDenied {
        policy_id: rule.policy_id.clone(),
        rule_id: rule.rule_id.clone(),
        reason,
    });
}

/// Admitted `AccessIR` permit rules for governed actions and entity reads.
#[derive(Debug, Default)]
pub(super) struct PolicySnapshot {
    /// When `true`, policy refresh failed and actions and reads fail closed.
    fail_closed: bool,
    /// The committed definitions identity these rules were compiled from.
    pub(super) identity: Option<(u64, String)>,
    /// The foreign-write revision at which the retained receipt was verified.
    pub(super) foreign_revision: Option<u64>,
    rules: std::sync::Arc<PolicyRules>,
}

#[derive(Debug, Default)]
struct PolicyRules {
    /// For each action that declares an `access` policy, every `AccessRule` in
    /// the referenced `AccessIR` policy matching that action id. An empty `Vec`
    /// means the referenced policy was missing, non-`AccessIR`, or had no
    /// matching rule (fail closed).
    governed: BTreeMap<String, Vec<PolicyRule>>,
    reads: BTreeMap<String, Vec<PolicyRule>>,
    slice_reads: BTreeMap<String, Vec<PolicyRule>>,
    reference_actions: BTreeSet<String>,
    relation_roles: BTreeMap<String, BTreeSet<String>>,
    /// Every admitted object type and the names it is (itself, transitive
    /// supertypes and interfaces). A row is governed by the declared read
    /// policy of every name in its concrete type's lineage.
    ancestry: BTreeMap<String, BTreeSet<String>>,
}

impl PolicySnapshot {
    pub(super) fn needs_refresh(
        &self,
        identity: Option<&(u64, String)>,
        foreign_revision: Option<u64>,
    ) -> bool {
        self.fail_closed
            || foreign_revision.is_none()
            || self.identity() != identity
            || self.foreign_revision != foreign_revision
    }

    pub(super) fn for_revision(
        &self,
        identity: (u64, String),
        foreign_revision: Option<u64>,
    ) -> Self {
        Self {
            identity: Some(identity),
            foreign_revision,
            rules: std::sync::Arc::clone(&self.rules),
            fail_closed: false,
        }
    }

    pub(super) fn covers_receipt(&self, digest: &str, foreign: Option<u64>) -> bool {
        foreign.is_some()
            && self.foreign_revision == foreign
            && self
                .identity()
                .is_some_and(|(_, receipt)| receipt == digest)
    }

    /// The committed definitions identity whose rules this snapshot holds.
    pub(super) fn identity(&self) -> Option<&(u64, String)> {
        if self.fail_closed {
            return None;
        }
        self.identity.as_ref()
    }

    pub(super) fn fail_closed() -> Self {
        Self {
            fail_closed: true,
            ..Self::default()
        }
    }

    pub(super) fn from_canonical_set(canonical_set: &str) -> Result<Self, Refusal> {
        let artifacts = kernel_set::retained_artifacts(canonical_set).map_err(Refusal::host)?;
        let model = kernel_set::serving_model(&artifacts).map_err(Refusal::host)?;
        Self::from_model(&artifacts, &model)
    }

    pub(super) fn from_installed_model(
        canonical_set: &str,
        model: &norn_cell::Model,
    ) -> Result<Self, Refusal> {
        let artifacts = kernel_set::retained_artifacts(canonical_set).map_err(Refusal::host)?;
        Self::from_model(&artifacts, model)
    }

    fn from_model(
        artifacts: &[norn_ir::ArtifactEnvelope],
        model: &norn_cell::Model,
    ) -> Result<Self, Refusal> {
        let actions = artifacts
            .iter()
            .filter(|artifact| artifact.kind() == ArtifactKind::Action)
            .map(|artifact| {
                serde_json::to_value(artifact.payload.to_json_value())
                    .and_then(serde_json::from_value::<ActionRoot>)
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(Refusal::host)?;
        let projection = norn_kernel::authz::cedar_projection::project_cedar_schema_with_catalog(
            &model.object_types().cloned().collect::<Vec<_>>(),
            &model.interfaces().cloned().collect::<Vec<_>>(),
            model.property_types(),
            &actions,
        );
        let ancestry = type_ancestry(model);
        let mut policies: BTreeMap<&str, Vec<PolicyRule>> = BTreeMap::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Policy {
                continue;
            }
            let decoded = serde_json::to_value(artifact.payload.to_json_value())
                .and_then(serde_json::from_value::<PolicyRoot>);
            if let Ok(PolicyRoot::Access(access)) = decoded {
                let mut rules =
                    norn_kernel::authz::expand_generic_access_rules(&access, &projection)
                        .map_err(Refusal::host)?;
                rules.extend(access.rules);
                policies.insert(
                    artifact.artifact_id.as_str(),
                    rules
                        .into_iter()
                        .map(|rule| PolicyRule {
                            #[cfg(feature = "scenario-harness")]
                            policy_id: access.policy_id.clone(),
                            rule,
                        })
                        .collect(),
                );
            }
        }
        let (reads, slice_reads) = index_reads(&policies);
        let mut governed = BTreeMap::new();
        for action in &actions {
            let Some(access_ref) = &action.access else {
                continue;
            };
            let rules = policies.get(access_ref.artifact_id.as_str()).map_or_else(
                Vec::new,
                |policy_rules| {
                    policy_rules
                        .iter()
                        .filter(|rule| rule.actions.iter().any(|id| id == &action.action_id))
                        .cloned()
                        .collect()
                },
            );
            governed.insert(action.action_id.clone(), rules);
        }
        let relation_roles = reads
            .iter()
            .map(|(kind, rules)| {
                let roles = rules
                    .iter()
                    .flat_map(|rule| &rule.all_of)
                    .filter_map(|condition| {
                        if let AccessCondition::Rel(rel) = condition
                            && rel.from == norn_ir::access::RelEndpoint::Resource
                        {
                            Some(rel.role.as_str().to_owned())
                        } else {
                            None
                        }
                    })
                    .collect();
                (kind.clone(), roles)
            })
            .collect();
        let safe_types = row_independent_types(&ancestry, &reads, &slice_reads);
        let reference_actions = reference_actions(&actions, &governed, &safe_types);
        Ok(Self {
            rules: std::sync::Arc::new(PolicyRules {
                governed,
                reads,
                slice_reads,
                reference_actions,
                relation_roles,
                ancestry,
            }),
            ..Self::default()
        })
    }

    pub(super) fn supports_reference_lineage(&self, action: &ActionRoot) -> bool {
        self.identity().is_some() && self.rules.reference_actions.contains(&action.action_id)
    }

    fn has_read_policy(&self, object_type: &str) -> bool {
        self.rules.reads.contains_key(object_type)
            || self.rules.slice_reads.contains_key(object_type)
    }

    /// The declared read-policy types governing `object_type`: every name in
    /// its lineage (itself, supertypes, interfaces) that declares `norn.read`
    /// or `norn.read.slice`.
    fn governing(&self, object_type: &str) -> Vec<&str> {
        self.rules.ancestry.get(object_type).map_or_else(
            || {
                self.rules
                    .reads
                    .get_key_value(object_type)
                    .or_else(|| self.rules.slice_reads.get_key_value(object_type))
                    .map(|(name, _rules)| name.as_str())
                    .into_iter()
                    .collect()
            },
            |lineage| {
                lineage
                    .iter()
                    .map(String::as_str)
                    .filter(|name| self.has_read_policy(name))
                    .collect()
            },
        )
    }

    /// `object_type` and every admitted type that is a subtype or
    /// implementation of it: every concrete type a read of it can return.
    fn readable_as<'a>(&'a self, object_type: &'a str) -> BTreeSet<&'a str> {
        self.rules
            .ancestry
            .iter()
            .filter(|(_concrete, lineage)| lineage.contains(object_type))
            .map(|(concrete, _lineage)| concrete.as_str())
            .chain(std::iter::once(object_type))
            .collect()
    }

    /// A declared read policy replaces the standard-role default. Every
    /// declared policy along the concrete type's lineage (supertypes and
    /// interfaces included) must allow the read, so a subtype row is never
    /// disclosed past a base type's policy. Direct reads (`allow_slice = false`)
    /// consult only `norn.read`; action slice reads (`allow_slice = true`)
    /// consult `norn.read` or purpose-scoped `norn.read.slice`.
    pub(super) fn authorize_read(
        &self,
        actor: &LocalActor,
        object_type: &str,
        stage: &EvalStage<'_>,
    ) -> Result<bool, Refusal> {
        self.authorize_read_with(actor, object_type, stage, false)
    }

    /// Action slice read authorization: consults `norn.read` and purpose-scoped
    /// `norn.read.slice` rules without widening direct `get_object`/`list_objects`
    /// access.
    pub(super) fn authorize_slice_read(
        &self,
        actor: &LocalActor,
        object_type: &str,
        stage: &EvalStage<'_>,
    ) -> Result<bool, Refusal> {
        self.authorize_read_with(actor, object_type, stage, true)
    }

    fn authorize_read_with(
        &self,
        actor: &LocalActor,
        object_type: &str,
        stage: &EvalStage<'_>,
        allow_slice: bool,
    ) -> Result<bool, Refusal> {
        if self.fail_closed {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "local policy snapshot is fail-closed",
                Some(actor),
                None,
            );
            return Err(read_denied());
        }
        if !actor.is_valid() {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "actor identity or roles invalid",
                Some(actor),
                None,
            );
            return Err(read_denied());
        }
        let governing = self.governing(object_type);
        if governing.is_empty() {
            return Ok(false);
        }
        for governed in governing {
            let empty: &[PolicyRule] = &[];
            let direct = self.rules.reads.get(governed).map_or(empty, Vec::as_slice);
            let slice = if allow_slice {
                self.rules
                    .slice_reads
                    .get(governed)
                    .map_or(empty, Vec::as_slice)
            } else {
                empty
            };
            #[cfg(feature = "scenario-harness")]
            let mut last_reason = "no matching AccessIR read rule satisfied";
            #[cfg(feature = "scenario-harness")]
            let mut denied_rules: Vec<(&PolicyRule, &'static str)> = Vec::new();
            let mut allowed = false;
            for rule in direct.iter().chain(slice.iter()) {
                match authorize_read_traced(rule, actor, stage, governed) {
                    Ok(()) => {
                        allowed = true;
                        break;
                    }
                    #[cfg(feature = "scenario-harness")]
                    Err(reason) => {
                        last_reason = reason;
                        denied_rules.push((rule, reason));
                    }
                    #[cfg(not(feature = "scenario-harness"))]
                    Err(_) => {}
                }
            }
            if !allowed {
                #[cfg(feature = "scenario-harness")]
                {
                    for (rule, reason) in denied_rules {
                        record_rule_denied(rule, reason);
                    }
                    super::explore_trace::record_denied(last_reason, Some(actor), None);
                }
                return Err(read_denied());
            }
        }
        Ok(true)
    }

    /// Whether `actor` may read every row any read of `object_type` can
    /// return, decided from policy and roles alone, never from stored rows.
    /// Multi-row action reads (aggregates, link and predicate slices) require
    /// it: a row-conditional grant would let a hidden row change the result
    /// or the refusal, an existence oracle. Undeclared types use the local
    /// Values role table.
    pub(super) fn authorize_full_slice_read(
        &self,
        actor: &LocalActor,
        object_type: &str,
        scope: &CellScope,
    ) -> bool {
        if self.fail_closed || !actor.is_valid() {
            return false;
        }
        self.readable_as(object_type).into_iter().all(|concrete| {
            let governing = self.governing(concrete);
            if governing.is_empty() {
                return actor.has_any(&["member", "admin", "owner"]);
            }
            let stage = EvalStage::ReadCollection {
                scope,
                target_type: concrete,
                defer_relations: false,
            };
            let rule_unconditional = |governed: &str, rules: &[PolicyRule]| {
                rules.iter().any(|rule| {
                    !rule.all_of.iter().any(AccessCondition::reads_row)
                        && eval_rule_as(rule, actor, &stage, Some(governed)).is_ok()
                })
            };
            governing.into_iter().all(|governed| {
                self.rules
                    .reads
                    .get(governed)
                    .is_some_and(|rules| rule_unconditional(governed, rules))
                    || self
                        .rules
                        .slice_reads
                        .get(governed)
                        .is_some_and(|rules| rule_unconditional(governed, rules))
            })
        })
    }

    /// Relation roles named by any declared read policy governing `object_type`.
    pub(super) fn relation_roles(&self, object_type: &str) -> BTreeSet<String> {
        self.governing(object_type)
            .into_iter()
            .filter_map(|governed| self.rules.relation_roles.get(governed))
            .flatten()
            .cloned()
            .collect()
    }

    pub(super) fn authorize_action(
        &self,
        actor: &LocalActor,
        action_id: &str,
        stage: &EvalStage<'_>,
    ) -> Result<(), String> {
        if self.fail_closed {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "local policy snapshot is fail-closed",
                Some(actor),
                None,
            );
            return Err(format!(
                "{}: local policy snapshot is fail-closed",
                codes::AUTHZ_DENIED
            ));
        }
        if !actor.is_valid() {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "actor identity or roles invalid",
                Some(actor),
                None,
            );
            return Err(codes::AUTHZ_DENIED.to_owned());
        }
        if let Some(rules) = self.rules.governed.get(action_id) {
            return authorize_governed_action(rules, actor, action_id, stage);
        }
        if let EvalStage::Kernel {
            cell_scope,
            request_scope,
            ..
        } = stage
            && let Err(reason) = kernel_scope_matches_cell(cell_scope, request_scope)
        {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(reason, Some(actor), None);
            return Err(format!("{}: {reason}", codes::AUTHZ_DENIED));
        }
        if actor.has_any(&["member", "admin", "owner"]) {
            #[cfg(feature = "scenario-harness")]
            {
                use super::explore_trace::{AuthzTrace, record};
                if let Some(role) = actor
                    .roles
                    .iter()
                    .find(|role| matches!(role.as_str(), "member" | "admin" | "owner"))
                {
                    record(|| AuthzTrace::UngovernedRoleFallback { role: role.clone() });
                }
                record(|| AuthzTrace::UncheckedAction);
            }
            Ok(())
        } else {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "actor lacks required role for ungoverned action",
                Some(actor),
                None,
            );
            Err(codes::AUTHZ_DENIED.to_owned())
        }
    }
}

type RulesByType = BTreeMap<String, Vec<PolicyRule>>;

fn reference_actions(
    actions: &[ActionRoot],
    governed: &RulesByType,
    safe_types: &BTreeSet<String>,
) -> BTreeSet<String> {
    let safe_type = |name: &str| safe_types.contains(name);
    actions
        .iter()
        .filter(|action| {
            let Some(norn_ir::ActionEffectProgram::UpsertInputObject { object_kind, .. }) =
                &action.effect_program
            else {
                return false;
            };
            (action.access.is_none()
                || governed
                    .get(&action.action_id)
                    .is_some_and(|rules| !rules.is_empty() && rules.iter().all(role_only)))
                && safe_type(object_kind)
                && action
                    .slice
                    .iter()
                    .all(|entry| safe_type(entry.object_type.as_str()))
                && action
                    .aggregates
                    .iter()
                    .all(|entry| safe_type(entry.object_type.as_str()))
                && action
                    .create_links
                    .iter()
                    .all(|entry| safe_type(entry.target_type.as_str()))
        })
        .map(|action| action.action_id.clone())
        .collect()
}

fn role_only(rule: &PolicyRule) -> bool {
    rule.all_of
        .iter()
        .all(|condition| matches!(condition, AccessCondition::Role(_)))
}

/// A read of any ancestor may return a concrete row governed by every policy
/// in that row's lineage, including policies declared on implemented interfaces.
fn row_independent_types(
    ancestry: &BTreeMap<String, BTreeSet<String>>,
    reads: &RulesByType,
    slice_reads: &RulesByType,
) -> BTreeSet<String> {
    let conditional: BTreeSet<_> = reads
        .iter()
        .chain(slice_reads)
        .filter(|(_, rules)| !rules.iter().all(role_only))
        .map(|(ty, _)| ty.clone())
        .collect();
    let mut safe: BTreeSet<_> = ancestry.values().flatten().cloned().collect();
    for lineage in ancestry
        .values()
        .filter(|lineage| !lineage.is_disjoint(&conditional))
    {
        for ty in lineage {
            safe.remove(ty);
        }
    }
    safe
}

fn index_reads(policies: &BTreeMap<&str, Vec<PolicyRule>>) -> (RulesByType, RulesByType) {
    let mut reads: BTreeMap<String, Vec<PolicyRule>> = BTreeMap::new();
    let mut slice_reads: BTreeMap<String, Vec<PolicyRule>> = BTreeMap::new();
    for rules in policies.values() {
        for rule in rules {
            if rule.actions.iter().any(|id| id == READ_ACTION) {
                reads
                    .entry(rule.resource_type.0.clone())
                    .or_default()
                    .push(rule.clone());
            }
            if rule.actions.iter().any(|id| id == SLICE_READ_ACTION) {
                slice_reads
                    .entry(rule.resource_type.0.clone())
                    .or_default()
                    .push(rule.clone());
            }
        }
    }
    (reads, slice_reads)
}

/// Every admitted object type and the names it is: itself, its transitive
/// supertypes and its interfaces.
fn type_ancestry(model: &norn_cell::Model) -> BTreeMap<String, BTreeSet<String>> {
    let names: Vec<&str> = model
        .object_types()
        .map(|def| def.name.as_str())
        .chain(model.interfaces().map(|def| def.name.as_str()))
        .collect();
    model
        .object_types()
        .map(|def| {
            let concrete = def.name.as_str();
            let lineage = names
                .iter()
                .filter(|name| **name == concrete || model.is_a(concrete, name))
                .map(|name| (*name).to_owned())
                .collect();
            (concrete.to_owned(), lineage)
        })
        .collect()
}

fn require_local_cell_dimensions(dimensions: &[ScopeDimension]) -> Result<(), &'static str> {
    for &dim in dimensions {
        match dim {
            ScopeDimension::Org | ScopeDimension::Environment => {}
            ScopeDimension::Tenant => {
                return Err("scope dimension `tenant` is not present in local cell scope");
            }
            ScopeDimension::Workspace => {
                return Err("scope dimension `workspace` is not present in local cell scope");
            }
            ScopeDimension::BusinessUnit => {
                return Err("scope dimension `businessUnit` is not present in local cell scope");
            }
        }
    }
    Ok(())
}

pub(super) fn kernel_scope_matches_cell(
    cell_scope: &CellScope,
    request_scope: &BTreeMap<String, String>,
) -> Result<(), &'static str> {
    if request_scope
        .keys()
        .any(|key| !matches!(key.as_str(), "orgId" | "environmentId"))
    {
        return Err("unsupported scope dimension in action request");
    }
    if cell_scope.org_id.trim().is_empty() || cell_scope.environment_id.trim().is_empty() {
        return Err("cell scope is incomplete");
    }
    if request_scope.get("orgId").map(String::as_str) != Some(cell_scope.org_id.as_str()) {
        return Err("request orgId does not match cell scope");
    }
    if request_scope.get("environmentId").map(String::as_str)
        != Some(cell_scope.environment_id.as_str())
    {
        return Err("request environmentId does not match cell scope");
    }
    Ok(())
}

fn scope_satisfies(
    dimensions: &[ScopeDimension],
    stage: &EvalStage<'_>,
) -> Result<(), &'static str> {
    if !dimensions.contains(&ScopeDimension::Org) {
        return Err("policy rule missing mandatory org scope dimension");
    }
    match stage {
        EvalStage::PreStorage { scope }
        | EvalStage::ReadCollection { scope, .. }
        | EvalStage::Read { scope, .. } => {
            if scope.org_id.trim().is_empty() || scope.environment_id.trim().is_empty() {
                return Err("request scope is incomplete");
            }
            require_local_cell_dimensions(dimensions)
        }
        EvalStage::Kernel {
            cell_scope,
            request_scope,
            ..
        } => {
            kernel_scope_matches_cell(cell_scope, request_scope)?;
            require_local_cell_dimensions(dimensions)
        }
    }
}

fn eval_resource_literal(
    actual: &RuntimeValue,
    op: ResourceCompareOp,
    expected: &AccessLiteral,
) -> Result<(), &'static str> {
    let matched = match expected {
        AccessLiteral::Bool(exp) => {
            let Some(act) = actual.as_bool() else {
                return Err("resource property type mismatch: expected boolean");
            };
            match op {
                ResourceCompareOp::Eq => act == *exp,
                ResourceCompareOp::Ne => act != *exp,
                ResourceCompareOp::Lt
                | ResourceCompareOp::Le
                | ResourceCompareOp::Gt
                | ResourceCompareOp::Ge
                | ResourceCompareOp::In => {
                    return Err("unsupported comparison operator for boolean resource property");
                }
            }
        }
        AccessLiteral::Long(exp) => {
            let RuntimeValue::Number(number) = actual else {
                return Err("resource property type mismatch: expected integer");
            };
            let Some(act) = actual.as_i64().filter(|_| number.is_integer()) else {
                return Err("resource property type mismatch: expected integer");
            };
            match op {
                ResourceCompareOp::Eq => act == *exp,
                ResourceCompareOp::Ne => act != *exp,
                ResourceCompareOp::Lt => act < *exp,
                ResourceCompareOp::Le => act <= *exp,
                ResourceCompareOp::Gt => act > *exp,
                ResourceCompareOp::Ge => act >= *exp,
                ResourceCompareOp::In => {
                    return Err("`in` resource operator requires principalAttribute set");
                }
            }
        }
        AccessLiteral::String(exp) => {
            let Some(act) = actual.as_str() else {
                return Err("resource property type mismatch: expected string");
            };
            match op {
                ResourceCompareOp::Eq => act == exp.as_str(),
                ResourceCompareOp::Ne => act != exp.as_str(),
                ResourceCompareOp::Lt
                | ResourceCompareOp::Le
                | ResourceCompareOp::Gt
                | ResourceCompareOp::Ge
                | ResourceCompareOp::In => {
                    return Err("unsupported comparison operator for string resource property");
                }
            }
        }
    };
    if matched {
        Ok(())
    } else {
        Err("resource predicate not satisfied")
    }
}

fn eval_condition(
    cond: &AccessCondition,
    actor: &LocalActor,
    stage: &EvalStage<'_>,
) -> Result<(), &'static str> {
    match cond {
        AccessCondition::Role(role) => {
            if !role.any_of.is_empty() && actor.has_any_owned(&role.any_of) {
                Ok(())
            } else {
                Err("role predicate not satisfied")
            }
        }
        AccessCondition::Resource(res) => match &res.value {
            ResourceOperand::PrincipalAttribute(attr)
                if attr.principal_attribute == "id"
                    && matches!(res.op, ResourceCompareOp::Eq | ResourceCompareOp::Ne)
                    && matches!(
                        stage,
                        EvalStage::Read { .. } | EvalStage::ReadCollection { .. }
                    ) =>
            {
                match stage {
                    EvalStage::ReadCollection { .. } => Ok(()),
                    EvalStage::Read { target_values, .. } => {
                        let actual = target_values
                            .and_then(|values| values.get(&res.name))
                            .and_then(RuntimeValue::as_str)
                            .ok_or("principal id predicate requires a string property")?;
                        if (actual == actor.user_id) == (res.op == ResourceCompareOp::Eq) {
                            Ok(())
                        } else {
                            Err("resource predicate not satisfied")
                        }
                    }
                    _ => Err("principal id predicate requires a read stage"),
                }
            }
            ResourceOperand::PrincipalAttribute(_) => {
                Err("principalAttribute resource predicate cannot be verified in local cell")
            }
            ResourceOperand::Literal(lit) => {
                if res.op == ResourceCompareOp::In {
                    return Err("`in` resource operator requires principalAttribute set");
                }
                match stage {
                    EvalStage::PreStorage { .. } | EvalStage::ReadCollection { .. } => Ok(()),
                    EvalStage::Kernel { target_values, .. }
                    | EvalStage::Read { target_values, .. } => {
                        let Some(values) = target_values else {
                            return Err("resource predicate requires target values");
                        };
                        let Some(actual) = values.get(&res.name) else {
                            return Err("resource property missing on target");
                        };
                        eval_resource_literal(actual, res.op, lit)
                    }
                }
            }
        },
        AccessCondition::Rel(rel) => {
            if rel.from != norn_ir::access::RelEndpoint::Resource || actor.represents.is_none() {
                return Err("relation predicate has no trusted represented resource");
            }
            match stage {
                EvalStage::ReadCollection {
                    defer_relations: true,
                    ..
                } => Ok(()),
                EvalStage::Read {
                    relations: Some(roles),
                    ..
                } if roles.contains(rel.role.as_str()) => Ok(()),
                EvalStage::PreStorage { .. }
                | EvalStage::Read { .. }
                | EvalStage::ReadCollection {
                    defer_relations: false,
                    ..
                }
                | EvalStage::Kernel { .. } => {
                    Err("relation predicate cannot be verified in this read snapshot")
                }
            }
        }
        AccessCondition::Context(_) => Err("context predicate cannot be verified in local cell"),
        AccessCondition::Marking(_) => Err("marking predicate cannot be verified in local cell"),
        AccessCondition::Entitlement(_) => {
            Err("entitlement predicate cannot be verified in local cell")
        }
    }
}

fn eval_rule(
    rule: &AccessRule,
    actor: &LocalActor,
    stage: &EvalStage<'_>,
) -> Result<(), &'static str> {
    let target = match stage {
        EvalStage::Kernel { target_type, .. }
        | EvalStage::Read { target_type, .. }
        | EvalStage::ReadCollection { target_type, .. } => Some(*target_type),
        EvalStage::PreStorage { .. } => None,
    };
    eval_rule_as(rule, actor, stage, target)
}

/// [`eval_rule`] for a rule governing `governed`: the target's own type or,
/// for a read, a supertype or interface in the target's lineage.
fn eval_rule_as(
    rule: &AccessRule,
    actor: &LocalActor,
    stage: &EvalStage<'_>,
    governed: Option<&str>,
) -> Result<(), &'static str> {
    scope_satisfies(&rule.scope.dimensions, stage)?;
    if governed.is_some_and(|governed| rule.resource_type.as_str() != governed) {
        return Err("policy rule resourceType does not match target");
    }
    for cond in &rule.all_of {
        eval_condition(cond, actor, stage)?;
    }
    Ok(())
}

fn authorize_governed_action(
    rules: &[PolicyRule],
    actor: &LocalActor,
    action_id: &str,
    stage: &EvalStage<'_>,
) -> Result<(), String> {
    if rules.is_empty() {
        #[cfg(feature = "scenario-harness")]
        super::explore_trace::record_denied("no matching AccessIR permit rule", Some(actor), None);
        return Err(format!(
            "{}: no matching AccessIR permit rule for `{action_id}`",
            codes::AUTHZ_DENIED
        ));
    }
    let mut last_reason = "no matching AccessIR rule satisfied";
    #[cfg(feature = "scenario-harness")]
    let mut denied_rules: Vec<(&PolicyRule, &'static str)> = Vec::new();
    for rule in rules {
        match authorize_action_traced(rule, actor, stage) {
            Ok(()) => return Ok(()),
            Err(reason) => {
                last_reason = reason;
                #[cfg(feature = "scenario-harness")]
                denied_rules.push((rule, reason));
            }
        }
    }
    #[cfg(feature = "scenario-harness")]
    {
        for (rule, reason) in denied_rules {
            record_rule_denied(rule, reason);
        }
        super::explore_trace::record_denied(last_reason, Some(actor), None);
    }
    Err(format!("{}: {last_reason}", codes::AUTHZ_DENIED))
}

fn authorize_action_traced(
    rule: &PolicyRule,
    actor: &LocalActor,
    stage: &EvalStage<'_>,
) -> Result<(), &'static str> {
    eval_rule(rule, actor, stage)?;
    #[cfg(feature = "scenario-harness")]
    record_match(rule, stage);
    Ok(())
}

fn authorize_read_traced(
    rule: &PolicyRule,
    actor: &LocalActor,
    stage: &EvalStage<'_>,
    governed: &str,
) -> Result<(), &'static str> {
    eval_rule_as(rule, actor, stage, Some(governed))?;
    #[cfg(feature = "scenario-harness")]
    record_match(rule, stage);
    Ok(())
}
