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
    AccessCondition, AccessLiteral, AccessRule, PolicyRoot, ResourceCompareOp, ResourceOperand,
    ScopeDimension,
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
pub(super) struct PolicyRule {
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
    reveal_rules: Vec<AccessRule>,
    declassify_rules: Vec<AccessRule>,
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

    /// Whether `actor` satisfies every role condition of some governed
    /// action's permit rule: a domain role an installed access policy grants
    /// also reads the definitions its actions run under.
    pub(super) fn grants_domain_role(&self, actor: &LocalActor) -> bool {
        !self.fail_closed
            && self.rules.governed.values().flatten().any(|rule| {
                let mut roles = rule
                    .all_of
                    .iter()
                    .filter_map(|condition| match condition {
                        AccessCondition::Role(role) => Some(role),
                        AccessCondition::Marking(_)
                        | AccessCondition::Rel(_)
                        | AccessCondition::Context(_)
                        | AccessCondition::Resource(_)
                        | AccessCondition::Entitlement(_) => None,
                    })
                    .peekable();
                roles.peek().is_some() && roles.all(|role| actor.has_any_owned(&role.any_of))
            })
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
        Self::from_model(canonical_set, &artifacts, &model)
    }

    pub(super) fn from_installed_model(
        canonical_set: &str,
        model: &norn_cell::Model,
    ) -> Result<Self, Refusal> {
        let artifacts = kernel_set::retained_artifacts(canonical_set).map_err(Refusal::host)?;
        Self::from_model(canonical_set, &artifacts, model)
    }

    fn from_model(
        canonical_set: &str,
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
        let ancestry = super::policy_index::type_ancestry(model);
        let mut expanded = BTreeMap::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Policy {
                continue;
            }
            let decoded = artifact.payload.to_json_value().decode::<PolicyRoot>();
            if let Ok(PolicyRoot::Access(access)) = decoded {
                let mut rules =
                    norn_kernel::authz::expand_generic_access_rules(&access, &projection)
                        .map_err(Refusal::host)?;
                rules.extend(access.rules);
                expanded.insert(
                    artifact.artifact_id.as_str(),
                    norn_ir::access::AccessIr::with_rules(access.policy_id, rules),
                );
            }
        }
        let (ids, normalized): (Vec<_>, Vec<_>) = expanded.into_iter().unzip();
        let safe_types =
            super::policy_index::row_independent_types(&ancestry, canonical_set, &normalized);
        let policies = ids
            .into_iter()
            .zip(normalized)
            .map(|(id, access)| {
                let rules = access
                    .rules
                    .into_iter()
                    .map(|rule| PolicyRule {
                        #[cfg(feature = "scenario-harness")]
                        policy_id: access.policy_id.clone(),
                        rule,
                    })
                    .collect();
                (id, rules)
            })
            .collect();
        let (reads, slice_reads) = super::policy_index::index_reads(&policies);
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
        let reveal_rules = artifacts
            .iter()
            .filter_map(|artifact| norn_ir::access::decode_policy_reveal_rules(artifact).ok())
            .flatten()
            .collect();
        let declassify_rules = artifacts
            .iter()
            .filter_map(|artifact| norn_ir::access::decode_policy_declassify_rules(artifact).ok())
            .flatten()
            .collect();
        let reference_actions =
            super::policy_index::reference_actions(&actions, &governed, &safe_types);
        Ok(Self {
            rules: std::sync::Arc::new(PolicyRules {
                governed,
                reads,
                slice_reads,
                reveal_rules,
                declassify_rules,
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

    pub(super) fn action_declares_slice_type(
        &self,
        action: &ActionRoot,
        declared_type: &norn_ir::ObjectTypeName,
        concrete_type: Option<&norn_ir::ObjectTypeName>,
    ) -> bool {
        super::policy_index::action_declares_slice_type(
            &self.rules.ancestry,
            action,
            declared_type,
            concrete_type,
        )
    }

    pub(super) fn authorize_reveal(
        &self,
        actor: &LocalActor,
        marking_id: &str,
        scope: &CellScope,
    ) -> bool {
        if self.fail_closed || !actor.is_valid() {
            return false;
        }
        super::policy_index::authorize_reveal(&self.rules.reveal_rules, actor, marking_id, scope)
    }

    pub(super) fn authorize_declassify(
        &self,
        actor: &LocalActor,
        marking_id: &str,
        scope: &CellScope,
    ) -> bool {
        if self.fail_closed || !actor.is_valid() {
            return false;
        }
        super::policy_index::authorize_reveal(
            &self.rules.declassify_rules,
            actor,
            marking_id,
            scope,
        ) || super::policy_index::authorize_reveal(
            &self.rules.reveal_rules,
            actor,
            marking_id,
            scope,
        )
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
        self.authorize_full_read(actor, object_type, scope, true)
    }

    /// Evidence requires an unconditional direct read, excluding slice-only grants.
    pub(super) fn authorize_full_read(
        &self,
        actor: &LocalActor,
        object_type: &str,
        scope: &CellScope,
        allow_slice: bool,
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
                    || allow_slice
                        && self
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

pub(super) type RulesByType = BTreeMap<String, Vec<PolicyRule>>;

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

pub(super) fn scope_satisfies(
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

pub(super) fn eval_resource_literal(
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
            ResourceOperand::PrincipalAttribute(attr) => {
                super::policy::eval_resource_principal_attr(
                    res.name.as_str(),
                    res.op,
                    &attr.principal_attribute,
                    actor,
                    stage,
                )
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
