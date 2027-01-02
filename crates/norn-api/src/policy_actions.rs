use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_cell::Model;
use norn_ir::Keyed as _;
use norn_ir::access::{AccessIr, AccessRule};
use norn_ir::v2::claims::BindingMode;
use norn_ir::{ActionRoot, ArtifactEnvelope, ArtifactKind, InterfaceDef, ObjectTypeDef};
use norn_kernel::ActionAuthzRequest;
use norn_kernel::authz::cedar_projection::{CedarAttribute, CedarPrincipalAttribute};
use norn_kernel::authz::{
    self, AccessRequest, AttrValue, Binding, Pdp, ResourceInput, ScopeKey, UnboundProfile,
};

use crate::access_schema::{AccessSchemas, RulesOnce, ScalarAttributes};
use crate::actions::timers::primary_binding;
use crate::declared_reads::{ReadCaller, has_read_or_slice_action, named_fields, row_attributes};

pub(super) type ScopedReads = BTreeMap<String, Vec<AccessRule>>;

struct ActionPdp {
    pdp: Pdp,
    principal_attributes: BTreeMap<String, CedarPrincipalAttribute>,
}

impl ActionPdp {
    fn compile(schemas: &mut AccessSchemas<'_>, documents: &[AccessIr]) -> Option<Self> {
        let principal_attributes =
            authz::infer_principal_attributes(documents, schemas.plain()).ok()?;
        let shared = schemas.for_principal(&principal_attributes).ok()?;
        let compiled =
            authz::compile_all_projected(&shared.schema, documents, &shared.projection).ok()?;
        Some(Self {
            pdp: Pdp::new(compiled, &[]).ok()?,
            principal_attributes,
        })
    }
}

struct CompiledActionPolicy {
    base: Arc<ActionPdp>,
    standing: Arc<ActionPdp>,
    confined: Option<Arc<ActionPdp>>,
    row_scoped: BTreeSet<String>,
    named_fields: BTreeMap<String, BTreeSet<String>>,
    attributes: Arc<ScalarAttributes>,
    action_ids: BTreeSet<String>,
}

#[derive(Default)]
pub(super) struct DeclaredActions {
    by_artifact: BTreeMap<String, CompiledActionPolicy>,
    by_action: BTreeMap<String, String>,
    creating: BTreeSet<String>,
}

pub(super) fn access_policies(
    artifacts: &[ArtifactEnvelope],
) -> impl Iterator<Item = (&str, AccessIr)> {
    artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Policy)
        .filter_map(|artifact| {
            let access = crate::kernel_set::json_decode::decode_access_ir_ref(
                artifact.payload.as_object_map(),
            )?;
            Some((artifact.artifact_id.as_str(), access))
        })
}

pub(super) fn scoped_reads(artifacts: &[ArtifactEnvelope]) -> ScopedReads {
    let mut reads = ScopedReads::new();
    for (_, access) in access_policies(artifacts) {
        for rule in access
            .scoped_rules()
            .filter(|rule| has_read_or_slice_action(&rule.actions))
        {
            reads
                .entry(rule.resource_type.as_str().to_owned())
                .or_default()
                .push(rule.clone());
        }
    }
    reads
}

fn stays_in_scope(model: &Model, reads: &ScopedReads, rule: &AccessRule) -> bool {
    let target = rule.resource_type.as_str();
    let mut related = reads
        .iter()
        .filter(|(governor, _)| {
            *governor == target
                || model.object_types().any(|object| {
                    let object = object.name.as_str();
                    model.is_a(object, target) && model.is_a(object, governor)
                })
        })
        .peekable();
    related.peek().is_some()
        && related.all(|(_, reads)| reads.iter().any(|read| rule.stays_within(read)))
}

pub(super) fn unconfined_rules(
    model: &Model,
    artifacts: &[ArtifactEnvelope],
) -> Vec<(String, AccessRule)> {
    let reads = scoped_reads(artifacts);
    let changed: BTreeMap<String, String> = artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Action)
        .filter_map(|artifact| {
            let action = crate::kernel_set::json_decode::decode_object_ref::<ActionRoot>(
                artifact.payload.as_object_map(),
            )
            .ok()?;
            let target = primary_binding(&action)?;
            (target.mode != BindingMode::Produce)
                .then_some((action.action_id, target.object_type.0))
        })
        .collect();
    access_policies(artifacts)
        .flat_map(|(_, access)| {
            let policy_id = access.policy_id;
            access
                .rules
                .into_iter()
                .map(move |rule| (policy_id.clone(), rule))
        })
        .filter_map(|(policy_id, mut rule)| {
            rule.actions.retain(|action| {
                changed
                    .get(action)
                    .is_some_and(|target| target == rule.resource_type.as_str())
            });
            (!rule.actions.is_empty() && !stays_in_scope(model, &reads, &rule))
                .then_some((policy_id, rule))
        })
        .collect()
}

impl DeclaredActions {
    pub(super) fn compile_model(model: &Model, artifacts: &[ArtifactEnvelope]) -> Self {
        let types: Vec<ObjectTypeDef> = model.object_types().cloned().collect();
        let interfaces: Vec<InterfaceDef> = model.interfaces().cloned().collect();
        let mut actions = Vec::new();
        let mut by_action = BTreeMap::new();
        let mut creating = BTreeSet::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Action {
                continue;
            }
            if let Ok(action) = crate::kernel_set::json_decode::decode_object_ref::<ActionRoot>(
                artifact.payload.as_object_map(),
            ) {
                if let Some(access) = &action.access {
                    by_action.insert(action.action_id.clone(), access.artifact_id.clone());
                }
                if primary_binding(&action)
                    .is_some_and(|target| target.mode == BindingMode::Produce)
                {
                    creating.insert(action.action_id.clone());
                }
                actions.push(action);
            }
        }
        let action_set: BTreeSet<String> = actions.iter().map(|a| a.action_id.clone()).collect();
        if action_set.is_empty() {
            return Self {
                by_artifact: BTreeMap::new(),
                by_action,
                creating,
            };
        }
        let interface_names: BTreeSet<&str> = interfaces.iter().map(|i| i.name.as_str()).collect();
        let reads = scoped_reads(artifacts);
        let mut schemas = AccessSchemas::new(&types, &interfaces, model.property_types(), &actions);
        let mut by_artifact = BTreeMap::new();
        for (artifact_id, access) in access_policies(artifacts) {
            if let Some(compiled) = compile_policy_artifact(
                model,
                &mut schemas,
                (&interface_names, &action_set),
                &reads,
                access,
            ) {
                by_artifact.insert(artifact_id.to_owned(), compiled);
            }
        }
        Self {
            by_artifact,
            by_action,
            creating,
        }
    }

    pub(super) fn creates(&self, action_id: &str) -> bool {
        self.creating.contains(action_id)
    }

    pub(super) fn has_policy_for(&self, action_id: &str) -> bool {
        let Some(policy_id) = self.by_action.get(action_id) else {
            return false;
        };
        self.by_artifact
            .get(policy_id)
            .is_some_and(|compiled| compiled.action_ids.contains(action_id))
    }

    pub(super) fn scopes_rows(&self, action_id: &str) -> bool {
        self.by_action
            .get(action_id)
            .and_then(|policy_id| self.by_artifact.get(policy_id))
            .is_none_or(|compiled| compiled.row_scoped.contains(action_id))
    }

    pub(super) fn named_fields(&self, action: &ActionRoot) -> Option<BTreeSet<String>> {
        let policy = self.by_artifact.get(&action.access.as_ref()?.artifact_id)?;
        policy.named_fields.get(&action.action_id).cloned()
    }

    pub(super) fn permits(
        &self,
        caller: &ReadCaller<'_>,
        request: &ActionAuthzRequest<'_>,
    ) -> bool {
        self.decide(caller, request, |compiled| Some(&compiled.base))
    }

    pub(super) fn permits_in_scope(
        &self,
        caller: &ReadCaller<'_>,
        request: &ActionAuthzRequest<'_>,
    ) -> bool {
        self.decide(caller, request, |compiled| compiled.confined.as_ref())
    }

    pub(super) fn admits_caller(
        &self,
        caller: &ReadCaller<'_>,
        request: &ActionAuthzRequest<'_>,
    ) -> bool {
        self.decide(caller, request, |compiled| Some(&compiled.standing))
    }

    fn decide(
        &self,
        caller: &ReadCaller<'_>,
        request: &ActionAuthzRequest<'_>,
        policy: impl FnOnce(&CompiledActionPolicy) -> Option<&Arc<ActionPdp>>,
    ) -> bool {
        let Some(access_ref) = &request.action.access else {
            return false;
        };
        let Some(compiled) = self.by_artifact.get(&access_ref.artifact_id) else {
            return false;
        };
        let Some(policy) = policy(compiled) else {
            return false;
        };
        let Some(scope) = scope_key_from_map(request.scope) else {
            return false;
        };
        let Some(principal) = caller.principal(&policy.principal_attributes) else {
            return false;
        };
        let object_type = request.target.object_type.as_str();
        let resource_attrs = request.target_values.map_or_else(BTreeMap::new, |values| {
            let raw = row_attributes(values);
            project_scalar_attributes(&compiled.attributes, object_type, &raw)
        });
        let action_id = request.action.action_id.as_str();
        let access_request = AccessRequest::new(
            &principal,
            Some(scope.clone()),
            action_id,
            action_id,
            ResourceInput {
                object_type: object_type.to_owned(),
                id: request.target.key.clone(),
                scope: scope.clone(),
                attributes: resource_attrs,
            },
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedAction),
        );
        crate::policy::with_request_entities(|memo| {
            policy
                .pdp
                .decide_with_direct_grant_using(
                    &access_request,
                    caller.subject_id,
                    principal.kind(),
                    &scope,
                    &[action_id],
                    memo,
                )
                .is_allow()
        })
    }
}

pub(super) fn scope_key_from_map(scope: &BTreeMap<String, String>) -> Option<ScopeKey> {
    let org = scope
        .get("orgId")
        .or_else(|| scope.get("org"))
        .filter(|value| !value.trim().is_empty())?
        .clone();
    Some(ScopeKey {
        org,
        environment: scope
            .get("environmentId")
            .or_else(|| scope.get("environment"))
            .cloned(),
        tenant: scope
            .get("tenantId")
            .or_else(|| scope.get("tenant"))
            .cloned(),
        workspace: scope
            .get("workspaceId")
            .or_else(|| scope.get("workspace"))
            .cloned(),
        business_unit: scope
            .get("businessUnitId")
            .or_else(|| scope.get("businessUnit"))
            .cloned(),
    })
}

fn confined_rules(model: &Model, reads: &ScopedReads, access: &AccessIr) -> Option<AccessIr> {
    let mut confined = access.clone();
    confined.generic_rules.clear();
    confined
        .rules
        .retain(|rule| stays_in_scope(model, reads, rule));
    (!confined.rules.is_empty()).then_some(confined)
}

fn compile_policy_artifact(
    model: &Model,
    schemas: &mut AccessSchemas<'_>,
    (interface_names, action_set): (&BTreeSet<&str>, &BTreeSet<String>),
    reads: &ScopedReads,
    mut access: AccessIr,
) -> Option<CompiledActionPolicy> {
    let mut action_ids = BTreeSet::new();
    let expanded_generic = authz::expand_generic_access_rules(&access, schemas.plain()).ok()?;
    let mut generic_matches_action = false;
    for rule in &expanded_generic {
        for act_id in &rule.actions {
            if action_set.contains(act_id) {
                generic_matches_action = true;
                action_ids.insert(act_id.clone());
            }
        }
    }
    if !generic_matches_action {
        access.generic_rules.clear();
    }
    access.rules.retain_mut(|rule| {
        let known_target = model.has_type(rule.resource_type.as_str())
            || BTreeSet::contains(interface_names, rule.resource_type.as_str());
        if !known_target {
            return false;
        }
        rule.actions.retain(|act_id| action_set.contains(act_id));
        for act_id in &rule.actions {
            action_ids.insert(act_id.clone());
        }
        !rule.actions.is_empty()
    });
    if access.rules.is_empty() && access.generic_rules.is_empty() {
        return None;
    }
    let attributes = schemas.scalars();
    let mut rules = RulesOnce::over(schemas, |schemas, documents| {
        ActionPdp::compile(schemas, documents).ok_or(())
    });
    let mut compile = |access: &AccessIr| rules.compile(vec![access.clone()]).ok();
    let base = compile(&access)?;
    let confined = match confined_rules(model, reads, &access) {
        Some(confined) => Some(compile(&confined)?),
        None => None,
    };
    let row_scoped = access
        .scoped_rules()
        .flat_map(|rule| rule.actions.iter().cloned())
        .collect();
    let listed = access.generic_rules.is_empty().then_some(&action_ids);
    let fields = listed.into_iter().flatten().filter_map(|id| {
        let rules = access.rules.iter().filter(|rule| rule.actions.contains(id));
        Some((id.clone(), named_fields(rules)?))
    });
    let fields: BTreeMap<_, _> = fields.keyed();
    for rule in &mut access.rules {
        rule.all_of.retain(|condition| !condition.reads_row());
    }
    let standing = compile(&access)?;
    Some(CompiledActionPolicy {
        base,
        standing,
        confined,
        row_scoped,
        named_fields: fields,
        attributes,
        action_ids,
    })
}

fn project_scalar_attributes(
    attributes: &BTreeMap<String, BTreeMap<String, CedarAttribute>>,
    object_type: &str,
    values: &BTreeMap<String, AttrValue>,
) -> BTreeMap<String, AttrValue> {
    let Some(projected) = attributes.get(object_type) else {
        return BTreeMap::new();
    };
    values
        .iter()
        .filter(|(name, value)| {
            matches!(
                (projected.get(name.as_str()), value),
                (Some(CedarAttribute::String), AttrValue::String(_))
                    | (Some(CedarAttribute::Bool), AttrValue::Bool(_))
                    | (Some(CedarAttribute::Long), AttrValue::Long(_))
            )
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .keyed()
}

#[cfg(test)]
mod tests {
    use super::{
        AccessIr, AccessSchemas, ActionPdp, ActionRoot, Arc, BTreeSet, Model, ObjectTypeDef,
        ScopedReads, compile_policy_artifact, confined_rules, stays_in_scope,
    };
    use norn_ir::access::AccessRule;
    use serde_json::{from_value, json};
    use std::slice;

    #[test]
    fn a_rule_is_confined_only_by_every_related_read() -> Result<(), Box<dyn std::error::Error>> {
        let text = json!([{"id": "company", "type": {"kind": "text"}}]);
        let types = [
            from_value(json!({"name": "floor.Expense", "properties": text,
                "implements": ["floor.Filed", "floor.Paid"]}))?,
            from_value(json!({"name": "floor.Note", "properties": text}))?,
        ];
        let interfaces = [
            from_value(json!({"name": "floor.Filed"}))?,
            from_value(json!({"name": "floor.Paid"}))?,
        ];
        let model = Model::from_definitions_with_interfaces(&types, &[], &interfaces)?;
        let rule = |action: &str, target: &str, own: bool| -> serde_json::Result<AccessRule> {
            let mut all_of = vec![json!({"role": {"anyOf": ["manager"]}})];
            if own {
                all_of.push(json!({"resource": {"name": "company", "op": "eq",
                    "value": {"principalAttribute": "company"}}}));
            }
            from_value(
                json!({"ruleId": "rule", "actions": [action], "resourceType": target,
                "scope": {"dimensions": ["org"]}, "allOf": all_of}),
            )
        };
        let (expense, filed, paid) = ("floor.Expense", "floor.Filed", "floor.Paid");
        for (governor, target, related) in [
            (filed, filed, true),
            (expense, expense, true),
            (filed, expense, true),
            (expense, filed, true),
            (filed, paid, true),
            (filed, "floor.Note", false),
        ] {
            let reads = ScopedReads::from([(
                governor.to_owned(),
                vec![rule("norn.read", governor, true)?],
            )]);
            for own in [false, true] {
                assert_eq!(
                    stays_in_scope(&model, &reads, &rule("floor.approve", target, own)?),
                    own && related,
                    "{governor} {target} {own}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn every_mix_of_row_conditions_compiles_with_and_without_them()
    -> Result<(), Box<dyn std::error::Error>> {
        let types = [from_value::<ObjectTypeDef>(
            json!({"name": "floor.Expense", "properties": [
                {"id": "company", "type": {"kind": "text"}},
                {"id": "asked_by", "type": {"kind": "text"}}
            ]}),
        )?];
        let model = Model::from_definitions(&types, &[])?;
        let actions = [from_value::<ActionRoot>(json!({
            "actionId": "floor.approve", "scopeRequired": ["orgId", "environmentId"],
            "idempotent": true, "ledgered": true, "inputSchema": {}, "outputSchema": {},
            "extensions": {"norn.v2/1.0.0": {"action": {"contract": {"bindings": [
                {"name": "expense", "objectType": "floor.Expense", "mode": "pin"}
            ]}}}}
        }))?];
        let named = BTreeSet::from(["floor.approve".to_owned()]);
        let conditions = [
            json!({"resource": {"name": "company", "op": "eq",
                "value": {"principalAttribute": "company"}}}),
            json!({"resource": {"name": "asked_by", "op": "ne",
                "value": {"principalAttribute": "subject_id"}}}),
        ];
        let rule = |id: usize, action: &str, chosen: usize| {
            let mut all_of = vec![json!({"role": {"anyOf": ["manager"]}})];
            all_of.extend(
                conditions
                    .iter()
                    .enumerate()
                    .filter(|(at, _)| chosen & (1 << at) != 0)
                    .map(|(_, condition)| condition.clone()),
            );
            json!({"ruleId": format!("rule{id}"), "actions": [action],
                "resourceType": "floor.Expense", "scope": {"dimensions": ["org"]},
                "allOf": all_of})
        };
        let mixes = 1_usize << conditions.len();
        for read in 0..mixes {
            let reads = ScopedReads::from([(
                "floor.Expense".to_owned(),
                vec![from_value(rule(0, "norn.read", read))?],
            )]);
            for first in 0..mixes {
                for second in 0..mixes {
                    let access = from_value::<AccessIr>(json!({
                        "accessVersion": "0.1", "policyId": "floor.desk",
                        "rules": [rule(1, "floor.approve", first), rule(2, "floor.approve", second)]
                    }))?;
                    let mut schemas = AccessSchemas::new(&types, &[], &[], &actions);
                    let compiled = compile_policy_artifact(
                        &model,
                        &mut schemas,
                        (&BTreeSet::new(), &named),
                        &reads,
                        access.clone(),
                    )
                    .ok_or_else(|| format!("{read} {first} {second}"))?;
                    let chosen = first | second;
                    let names = ["company", "asked_by"].into_iter().enumerate();
                    let names = names.filter(|(at, _)| chosen & (1 << at) != 0);
                    let named: BTreeSet<_> = names.map(|(_, name)| name.to_owned()).collect();
                    let fields = compiled.named_fields.get("floor.approve");
                    assert_eq!(fields, Some(&named));
                    let mut standing = access.clone();
                    for rule in &mut standing.rules {
                        rule.all_of.retain(|condition| !condition.reads_row());
                    }
                    let confined = confined_rules(&model, &reads, &access);
                    assert_eq!(compiled.confined.is_some(), confined.is_some());
                    let forms = [
                        (Some(&compiled.base), Some(access)),
                        (Some(&compiled.standing), Some(standing)),
                        (compiled.confined.as_ref(), confined),
                    ];
                    for (shared, rules) in &forms {
                        let (Some(shared), Some(rules)) = (shared, rules) else {
                            continue;
                        };
                        let alone = ActionPdp::compile(&mut schemas, slice::from_ref(rules))
                            .ok_or("alone")?;
                        assert_eq!(
                            shared.pdp.policy_set().to_cedar(),
                            alone.pdp.policy_set().to_cedar()
                        );
                        assert_eq!(shared.principal_attributes, alone.principal_attributes);
                        for (other, others) in &forms {
                            if let (Some(other), Some(others)) = (other, others) {
                                assert_eq!(Arc::ptr_eq(shared, other), rules == others);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
