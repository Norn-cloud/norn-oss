//! Full Cedar authorization and Separation-of-Duties (`SoD`) matrix driver.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use norn_kernel::authz::{
    AccessRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant, DenyReason, Pdp,
    PdpDecision, ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal, compile_all_projected,
    infer_principal_attributes,
};
use norn_kernel::cell_host::{JsonObject, JsonValue};
use norn_kernel::pack_mbt_support::cedar_projection::{
    CedarAttribute, CedarPrincipalAttribute, project_cedar_schema_with_catalog,
    project_cedar_schema_with_catalog_and_principal_attributes, project_host_access_schema,
};
use norn_kernel::pack_mbt_support::{
    AccessCondition, AccessLiteral, AccessRule, ActionEffectProgram, ObjectTypeDef, PdpExplanation,
    PropertyId, ResourceCompareOp, ResourceCondition, ResourceOperand, ScopeDimension,
    TransitionId, ValidatedPolicySet,
};
use norn_kernel::{ActionOutcome, ActionRefusal, commit_action};

use super::coverage::{DomainCoverage, ObservedPdpAuthorizer, PolicyRuleTarget};
use super::driver::{LawMode, assert_zero_ledger_writes, collect_prefix_guards, seed_and_walk};
use super::seed::{
    encode_action_wire_input, fill_missing_action_input_fields, seed_create_links_and_slice_targets,
};
use super::synth::{synthesize_guard_satisfying, synthesize_object};
use super::{
    AdmittedAction, PackEnv, PackHost, action_call, bail, bfs_from, ensure, strip_server_derived,
};

const READ_ACTION: &str = "norn.read";

struct CedarCtx<'a> {
    env: PackEnv<'a>,
    policy_set: &'a ValidatedPolicySet,
    projected_attrs: &'a BTreeMap<String, BTreeMap<String, CedarAttribute>>,
    principal_attrs: &'a BTreeMap<String, CedarPrincipalAttribute>,
    coverage: &'a Arc<Mutex<DomainCoverage>>,
    has_read_policies: bool,
}

struct RuleCtx<'a> {
    cedar: &'a CedarCtx<'a>,
    rule: &'a AccessRule,
    scope: &'a ScopeKey,
    foreign_scope: &'a ScopeKey,
    allowed_roles: &'a [String],
    hint: &'a PolicyRuleTarget,
}

struct ActionTarget<'a> {
    admitted: &'a AdmittedAction,
    effect: &'a ActionEffectProgram,
    object_type: &'a ObjectTypeDef,
    pdp: &'a Arc<Pdp>,
}

struct ActionAttempt<'a> {
    actor: &'a str,
    roles: &'a [String],
    caller_scope: &'a ScopeKey,
    resource_scope: &'a ScopeKey,
    label: &'a str,
    expect_allow: bool,
}

pub(crate) fn run_cedar_and_sod_phase<H: PackHost>(
    env: PackEnv<'_>,
    make_host: &mut impl FnMut(&str) -> Result<H, String>,
    coverage: &Arc<Mutex<DomainCoverage>>,
) -> Result<usize, String> {
    let pack = env.pack;
    if pack.access_policies.is_empty() {
        return Ok(0);
    }
    let roots: Vec<_> = pack.actions.iter().map(|a| a.root.clone()).collect();
    let plain = project_cedar_schema_with_catalog(
        &pack.object_types,
        &pack.interfaces,
        &pack.property_types,
        &roots,
    );
    let inferred = infer_principal_attributes(&pack.access_policies, &plain)
        .map_err(|e| format!("infer_principal_attributes: {e}"))?;
    let proj = project_cedar_schema_with_catalog_and_principal_attributes(
        &pack.object_types,
        &pack.interfaces,
        &pack.property_types,
        &roots,
        &inferred,
    );
    let host_schema = project_host_access_schema(&pack.object_types);
    let schema = AuthzSchema::from_projected_cedarschema_fragments(&[&proj.schema, &host_schema])
        .map_err(|e| format!("AuthzSchema: {e}"))?;
    let policy_set = compile_all_projected(&schema, &pack.access_policies, &proj)
        .map_err(|e| format!("compile_all_projected: {e}"))?;
    let has_read = pack
        .access_policies
        .iter()
        .flat_map(|p| &p.rules)
        .any(|r| r.actions.iter().any(|a| a == READ_ACTION));
    let ctx = CedarCtx {
        env,
        policy_set: &policy_set,
        projected_attrs: &proj.attributes,
        principal_attrs: &inferred,
        coverage,
        has_read_policies: has_read,
    };
    let (mut checks, mut seq) = (0usize, 0u64);
    for policy in &pack.access_policies {
        for rule in &policy.rules {
            let allowed_roles: Vec<_> = rule
                .all_of
                .iter()
                .filter_map(|c| {
                    if let AccessCondition::Role(rc) = c {
                        rc.any_of.first().cloned()
                    } else {
                        None
                    }
                })
                .collect();
            let hint = PolicyRuleTarget {
                policy_id: policy.policy_id.clone(),
                rule_id: rule.rule_id.clone(),
            };
            for aid in rule.actions.iter().filter(|a| a.as_str() != READ_ACTION) {
                let act = pack.actions.iter().find(|a| a.root.action_id == *aid);
                let req = act.map(|a| a.root.scope_required.as_slice());
                let scope = build_effective_scope(&rule.scope.dimensions, req, "org-mbt");
                let foreign = build_effective_scope(&rule.scope.dimensions, req, "org-foreign");
                let rc = RuleCtx {
                    cedar: &ctx,
                    rule,
                    scope: &scope,
                    foreign_scope: &foreign,
                    allowed_roles: &allowed_roles,
                    hint: &hint,
                };
                checks =
                    checks.saturating_add(verify_rule_action(&rc, aid, act, make_host, &mut seq)?);
            }
        }
    }
    Ok(checks)
}

fn verify_rule_action<H: PackHost>(
    rc: &RuleCtx<'_>,
    action_id: &str,
    action_opt: Option<&AdmittedAction>,
    make_host: &mut impl FnMut(&str) -> Result<H, String>,
    seq: &mut u64,
) -> Result<usize, String> {
    let pdp = build_rule_pdp(
        rc.cedar.policy_set,
        action_id,
        rc.cedar.has_read_policies,
        rc.scope,
        rc.foreign_scope,
    )?;
    let (pid, rid) = (&rc.hint.policy_id, &rc.hint.rule_id);
    let admitted = action_opt.ok_or_else(|| {
        format!("Cedar matrix: policy rule {pid}/{rid} references undeclared action '{action_id}'")
    })?;
    let effect = admitted.root.effect_program.as_ref()
        .ok_or_else(|| format!("Cedar matrix: action '{action_id}' in {pid}/{rid} has no effectProgram for runtime verification"))?;
    let ty = rc
        .cedar
        .env
        .pack
        .object_type(effect.target().object_kind)
        .ok_or_else(|| {
            format!(
                "Cedar matrix: action '{action_id}' targets unknown entity '{}'",
                effect.target().object_kind
            )
        })?;
    let target = ActionTarget {
        admitted,
        effect,
        object_type: ty,
        pdp: &pdp,
    };
    let unauth = vec!["__mbt_unauthorized_role__".to_owned()];
    let att = |actor, roles, caller_scope, label, expect_allow| ActionAttempt {
        actor,
        roles,
        caller_scope,
        resource_scope: rc.scope,
        label,
        expect_allow,
    };
    let mut attempts = vec![att(
        "actor-allowed",
        rc.allowed_roles,
        rc.scope,
        "authorized control",
        true,
    )];
    if !rc.allowed_roles.is_empty() {
        attempts.push(att(
            "actor-allowed",
            &unauth,
            rc.scope,
            "unauthorized role",
            false,
        ));
    }
    attempts.push(att(
        "actor-allowed",
        rc.allowed_roles,
        rc.foreign_scope,
        "foreign scope",
        false,
    ));
    let has_sod = rc.rule.all_of.iter().any(|c| {
        matches!(c, AccessCondition::Resource(r) if r.op == ResourceCompareOp::Ne && matches!(r.value, ResourceOperand::PrincipalAttribute(_)))
    });
    if has_sod {
        attempts.push(att(
            "actor-requester",
            rc.allowed_roles,
            rc.scope,
            "self-approver SoD",
            false,
        ));
    }
    let fixture_seq = seq.saturating_add(1);
    for a in &attempts {
        run_action_attempt(rc, &target, a, fixture_seq, make_host, seq)?;
    }
    Ok(attempts.len())
}

struct ReqTemplate {
    projected_attrs: BTreeMap<String, BTreeMap<String, CedarAttribute>>,
    prin_schema: BTreeMap<String, CedarPrincipalAttribute>,
    rule: AccessRule,
    roles: Vec<String>,
    caller_scope: ScopeKey,
    resource_scope: ScopeKey,
}

impl ReqTemplate {
    fn build(
        &self,
        actor: &str,
        action_id: &str,
        ty: &str,
        id: &str,
        values: Option<&JsonObject>,
    ) -> AccessRequest {
        let schema = self
            .projected_attrs
            .get(ty)
            .or_else(|| self.projected_attrs.get(self.rule.resource_type.as_str()));
        let res_attrs = schema.map_or_else(BTreeMap::new, |s| project_resource_attrs(values, s));
        let prin_attrs = build_principal_attrs(actor, &self.rule, &self.prin_schema);
        let prin =
            VerifiedPrincipal::new(actor, ActorKind::User, None, self.roles.clone(), prin_attrs);
        let res = ResourceInput {
            object_type: ty.into(),
            id: id.into(),
            scope: self.resource_scope.clone(),
            attributes: res_attrs,
        };
        AccessRequest::new(
            &prin,
            Some(self.caller_scope.clone()),
            action_id,
            action_id,
            res,
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedAction),
        )
    }
}

fn run_action_attempt<H: PackHost>(
    rc: &RuleCtx<'_>,
    target: &ActionTarget<'_>,
    attempt: &ActionAttempt<'_>,
    fixture_seq: u64,
    make_host: &mut impl FnMut(&str) -> Result<H, String>,
    seq: &mut u64,
) -> Result<(), String> {
    *seq = seq.saturating_add(1);
    let aid = target.admitted.root.action_id.as_str();
    let mut host = make_host(&format!("cedar-{aid}-{}", *seq))?;
    let obj_id = format!("cedar-obj-{fixture_seq}");
    let input = prepare_action_fixture(rc, target, &mut host, &obj_id, fixture_seq)?;
    let before = host.ledger_len();
    let tpl = Arc::new(ReqTemplate {
        projected_attrs: rc.cedar.projected_attrs.clone(),
        prin_schema: rc.cedar.principal_attrs.clone(),
        rule: rc.rule.clone(),
        roles: attempt.roles.to_vec(),
        caller_scope: attempt.caller_scope.clone(),
        resource_scope: attempt.resource_scope.clone(),
    });
    let act_tpl = Arc::clone(&tpl);
    let base = ObservedPdpAuthorizer::new(
        Arc::clone(target.pdp),
        Arc::clone(rc.cedar.coverage),
        Some(rc.hint.clone()),
        move |r| {
            Ok(act_tpl.build(
                r.actor,
                &r.action.action_id,
                r.target.object_type.as_str(),
                &r.target.key,
                r.target_values,
            ))
        },
    );
    let authz = if rc.cedar.has_read_policies {
        let (read_tpl, type_tpl) = (Arc::clone(&tpl), Arc::clone(&tpl));
        base.with_read_authorizers(
            move |r| {
                Ok(read_tpl.build(
                    r.actor,
                    READ_ACTION,
                    r.target.object_type.as_str(),
                    &r.target.key,
                    r.target_values,
                ))
            },
            move |r| Ok(type_tpl.build(r.actor, READ_ACTION, r.object_type.as_str(), "*", None)),
        )
    } else {
        base.allow_action_only_slice_reads()
    };
    let call = action_call(
        target.admitted,
        scope_key_to_map(attempt.caller_scope),
        attempt.actor.to_owned(),
        input,
        (
            format!("cedar-call-{}", *seq),
            format!("cedar-turn-{}", *seq),
        ),
        host.logical_now(),
    );
    let outcome = commit_action(&mut host, rc.cedar.env.catalog, &call, &authz);
    let exps = (authz.last_explanation(), authz.last_read_explanation());
    check_outcome(rc, &host, aid, attempt, before, &exps, outcome)
}

fn verify_deny<H: PackHost>(
    host: &H,
    before: usize,
    aid: &str,
    (pid, rid, lbl): (&str, &str, &str),
    exp: Option<&PdpExplanation>,
    kind: &str,
) -> Result<(), String> {
    ensure!(
        exp.is_some_and(|e| e.decision == PdpDecision::Deny(DenyReason::Access)),
        "Cedar matrix ({lbl}): expected {kind}DenyReason::Access for {pid}/{rid} action '{aid}', got explanation={exp:?}"
    );
    assert_zero_ledger_writes(host, before, aid, lbl)?;
    host.verify_ledger()
}

fn check_outcome<H: PackHost>(
    rc: &RuleCtx<'_>,
    host: &H,
    aid: &str,
    attempt: &ActionAttempt<'_>,
    before: usize,
    (exp, read_exp): &(Option<PdpExplanation>, Option<PdpExplanation>),
    outcome: Result<ActionOutcome, ActionRefusal<H::Error>>,
) -> Result<(), String> {
    let (pid, rid, lbl) = (
        rc.hint.policy_id.as_str(),
        rc.hint.rule_id.as_str(),
        attempt.label,
    );
    if attempt.expect_allow {
        return match outcome {
            Ok(_) => {
                ensure!(
                    host.ledger_len() > before,
                    "Cedar matrix ({lbl}): authorized control for '{aid}' did not append to ledger"
                );
                let ok_rule = exp.as_ref().is_some_and(|e| {
                    e.decision == PdpDecision::Allow
                        && e.determining_policies.iter().any(|p| {
                            p.policy_id.as_deref() == Some(pid) && p.rule_id.as_deref() == Some(rid)
                        })
                });
                ensure!(
                    ok_rule,
                    "Cedar matrix ({lbl}): authorized control for '{aid}' was not determined by {pid}/{rid}: explanation={exp:?}"
                );
                if let Some(re) = read_exp {
                    ensure!(
                        re.decision == PdpDecision::Allow,
                        "Cedar matrix ({lbl}): authorized control for '{aid}' recorded non-allow read explanation: {re:?}"
                    );
                }
                host.verify_ledger()
            }
            Err(err) => bail!(
                "Cedar matrix ({lbl}): authorized control for {pid}/{rid} action '{aid}' failed: {err}"
            ),
        };
    }
    match outcome {
        Err(ActionRefusal::PermissionDenied { .. }) => {
            verify_deny(host, before, aid, (pid, rid, lbl), exp.as_ref(), "")
        }
        Err(ActionRefusal::TargetNotFound) if rc.cedar.has_read_policies => verify_deny(
            host,
            before,
            aid,
            (pid, rid, lbl),
            read_exp.as_ref(),
            "read-policy ",
        ),
        Err(other) => bail!(
            "Cedar matrix ({lbl}): expected PermissionDenied for {pid}/{rid} action '{aid}', got non-authz error: {other}"
        ),
        Ok(_) => {
            bail!("Cedar matrix ({lbl}): action '{aid}' in {pid}/{rid} unexpectedly succeeded")
        }
    }
}

fn prepare_action_fixture<H: PackHost>(
    rc: &RuleCtx<'_>,
    target: &ActionTarget<'_>,
    host: &mut H,
    obj_id: &str,
    seq: u64,
) -> Result<JsonObject, String> {
    let id_field = target.effect.target().object_id_field;
    let mut vals = synthesize_object(rc.cedar.env.pack, target.object_type, obj_id, seq);
    vals.insert(id_field.to_owned(), JsonValue::String(obj_id.to_owned()));
    apply_rule_conditions(rc.rule, &mut vals);
    fill_missing_action_input_fields(&target.admitted.root.input_schema, &mut vals, obj_id, seq);
    match target.effect {
        ActionEffectProgram::FireTransition {
            lifecycle,
            transition,
            accept_receipt,
            ..
        } => {
            seed_transition_fixture(
                rc,
                target,
                (lifecycle, transition, id_field, obj_id, seq),
                host,
            )?;
            if let Some(b) = accept_receipt {
                let summary = b
                    .result_bindings
                    .iter()
                    .filter_map(|(p, m)| {
                        Some((m.as_str().to_owned(), vals.get(p.as_str())?.clone()))
                    })
                    .collect();
                if let Some(digest) =
                    host.seed_accepted_receipt(obj_id, b.manifest_digest.as_str(), summary)?
                {
                    vals.insert(b.reference_field.clone(), JsonValue::String(digest));
                }
            }
        }
        ActionEffectProgram::UpsertInputObject { .. }
        | ActionEffectProgram::MutateParentWithRows { .. } => {
            seed_create_links_and_slice_targets(
                rc.cedar.env,
                target.admitted,
                &mut vals,
                host,
                seq,
                &mut BTreeSet::new(),
            )?;
        }
    }
    encode_action_wire_input(&target.admitted.root.input_schema, &mut vals);
    strip_server_derived(&target.admitted.root, &mut vals);
    Ok(vals)
}

fn seed_transition_fixture<H: PackHost>(
    rc: &RuleCtx<'_>,
    target: &ActionTarget<'_>,
    (lc_prop, tr_id, id_field, obj_id, seq): (&PropertyId, &TransitionId, &str, &str, u64),
    host: &mut H,
) -> Result<(), String> {
    let ty = target.object_type;
    let ty_name = ty.name.as_str();
    let lifecycles = rc.cedar.env.catalog.lifecycles(&ty.name);
    let lc = lifecycles.get(lc_prop).ok_or_else(|| {
        format!(
            "Cedar fixture: {ty_name}.{} lifecycle not found for '{}'",
            lc_prop.as_str(),
            target.admitted.root.action_id
        )
    })?;
    let tr = lc
        .transitions
        .iter()
        .find(|t| t.id == *tr_id)
        .ok_or_else(|| {
            format!(
                "Cedar fixture: transition '{}' not found on {ty_name}.{}",
                tr_id.as_str(),
                lc_prop.as_str()
            )
        })?;
    let paths = bfs_from(lc, &lc.initial);
    let (init, prefix) = tr
        .from
        .iter()
        .find_map(|f| paths.get(f).cloned())
        .ok_or_else(|| {
            format!(
                "Cedar fixture: no reachable source state for {ty_name}.{}",
                tr_id.as_str()
            )
        })?;
    let mut guards = collect_prefix_guards(lc, &prefix);
    guards.extend(tr.guards.iter().cloned());
    let mut seeded = synthesize_guard_satisfying(rc.cedar.env.pack, ty, lc, &guards, obj_id, seq);
    seeded.insert(id_field.to_owned(), JsonValue::String(obj_id.to_owned()));
    seeded.insert(lc_prop.as_str().to_owned(), JsonValue::String(init));
    apply_rule_conditions(rc.rule, &mut seeded);
    seed_and_walk(
        host,
        rc.cedar.env,
        (ty, lc_prop.as_str(), obj_id),
        seeded,
        &prefix,
        LawMode::Strict,
        &mut BTreeSet::new(),
    )?;
    Ok(())
}

fn apply_rule_conditions(rule: &AccessRule, values: &mut JsonObject) {
    for cond in &rule.all_of {
        let AccessCondition::Resource(rc) = cond else {
            continue;
        };
        let ne = rc.op == ResourceCompareOp::Ne;
        let val = match &rc.value {
            ResourceOperand::Literal(AccessLiteral::Bool(b)) => {
                JsonValue::Bool(if ne { !*b } else { *b })
            }
            ResourceOperand::Literal(AccessLiteral::Long(n)) => JsonValue::from(match rc.op {
                ResourceCompareOp::Eq
                | ResourceCompareOp::Le
                | ResourceCompareOp::Ge
                | ResourceCompareOp::In => *n,
                ResourceCompareOp::Ne | ResourceCompareOp::Gt => n.saturating_add(1),
                ResourceCompareOp::Lt => n.saturating_sub(1),
            }),
            ResourceOperand::Literal(AccessLiteral::String(s)) => {
                JsonValue::String(if ne { format!("not-{s}") } else { s.clone() })
            }
            ResourceOperand::PrincipalAttribute(_) => {
                JsonValue::String(if ne { "actor-requester" } else { "shared-attr" }.into())
            }
        };
        values.insert(rc.name.clone(), val);
    }
}

fn project_resource_attrs(
    target: Option<&JsonObject>,
    schema: &BTreeMap<String, CedarAttribute>,
) -> BTreeMap<String, AttrValue> {
    let Some(vals) = target else {
        return BTreeMap::new();
    };
    schema
        .iter()
        .filter_map(|(name, kind)| {
            let attr = match (kind, vals.get(name)?) {
                (CedarAttribute::Bool, JsonValue::Bool(b)) => AttrValue::Bool(*b),
                (CedarAttribute::Long, JsonValue::Number(d)) => {
                    AttrValue::Long(d.to_string().parse::<i64>().ok()?)
                }
                (CedarAttribute::String, JsonValue::String(s)) => AttrValue::String(s.clone()),
                (
                    CedarAttribute::Bool
                    | CedarAttribute::Long
                    | CedarAttribute::String
                    | CedarAttribute::Decimal
                    | CedarAttribute::Link { .. },
                    _,
                ) => {
                    return None;
                }
            };
            Some((name.clone(), attr))
        })
        .collect()
}

fn build_principal_attrs(
    actor: &str,
    rule: &AccessRule,
    schema: &BTreeMap<String, CedarPrincipalAttribute>,
) -> BTreeMap<String, AttrValue> {
    let mut prin: BTreeMap<_, _> = schema
        .iter()
        .map(|(name, kind)| {
            let v = match kind {
                CedarPrincipalAttribute::Bool => AttrValue::Bool(true),
                CedarPrincipalAttribute::Long => AttrValue::Long(10),
                CedarPrincipalAttribute::String => AttrValue::String(actor.into()),
                CedarPrincipalAttribute::BoolSet => AttrValue::Set(vec![AttrValue::Bool(true)]),
                CedarPrincipalAttribute::LongSet => AttrValue::Set(vec![AttrValue::Long(10)]),
                CedarPrincipalAttribute::StringSet => {
                    AttrValue::Set(vec![AttrValue::String(actor.into())])
                }
            };
            (name.clone(), v)
        })
        .collect();
    for cond in &rule.all_of {
        if let AccessCondition::Resource(ResourceCondition {
            op,
            value: ResourceOperand::PrincipalAttribute(pa),
            ..
        }) = cond
            && *op != ResourceCompareOp::Ne
        {
            let name = pa.principal_attribute.clone();
            let shared = AttrValue::String("shared-attr".into());
            let val = if matches!(schema.get(&name), Some(CedarPrincipalAttribute::StringSet)) {
                AttrValue::Set(vec![shared])
            } else {
                shared
            };
            prin.insert(name, val);
        }
    }
    prin
}

fn build_rule_pdp(
    policy_set: &ValidatedPolicySet,
    action_id: &str,
    include_read: bool,
    scope: &ScopeKey,
    foreign: &ScopeKey,
) -> Result<Arc<Pdp>, String> {
    let mut caps = vec![action_id.to_owned()];
    if include_read {
        caps.push(READ_ACTION.to_owned());
    }
    let grant = |sub: &str, sc: &ScopeKey| CapabilityGrant {
        subject_id: sub.into(),
        actor_kind: ActorKind::User,
        agent_session_id: None,
        scope: Some(sc.clone()),
        capabilities: caps.clone(),
        binding: None,
    };
    let grants = [
        grant("actor-allowed", scope),
        grant("actor-requester", scope),
        grant("actor-allowed", foreign),
    ];
    Pdp::new(policy_set.clone(), &grants)
        .map(Arc::new)
        .map_err(|e| format!("Pdp: {e}"))
}

fn build_effective_scope(dims: &[ScopeDimension], req: Option<&[String]>, org: &str) -> ScopeKey {
    let has =
        |dim, key: &str| dims.contains(&dim) || req.is_some_and(|r| r.iter().any(|s| s == key));
    ScopeKey {
        org: org.into(),
        tenant: has(ScopeDimension::Tenant, "tenantId").then(|| "tenant-mbt".into()),
        workspace: has(ScopeDimension::Workspace, "workspaceId").then(|| "ws-mbt".into()),
        environment: has(ScopeDimension::Environment, "environmentId").then(|| "dev".into()),
        business_unit: has(ScopeDimension::BusinessUnit, "businessUnitId").then(|| "bu-mbt".into()),
    }
}

fn scope_key_to_map(scope: &ScopeKey) -> BTreeMap<String, String> {
    let mut map = BTreeMap::from([("orgId".into(), scope.org.clone())]);
    for (k, v) in [
        ("tenantId", &scope.tenant),
        ("workspaceId", &scope.workspace),
        ("environmentId", &scope.environment),
        ("businessUnitId", &scope.business_unit),
    ] {
        if let Some(val) = v {
            map.insert(k.into(), val.clone());
        }
    }
    map
}
