mod eligibility;
mod evidence;

pub(super) use eligibility::check_owner;

use std::collections::BTreeSet;

use norn_ir::v2::claims::{ActionContractV2, BindingMode, ResourceBinding};
use norn_ir::v2::core::Op;
use norn_ir::v2::decision::{CountBinding, DecisionBasis};
use norn_ir::v2::ty::CoreType;
use serde_json::Value;

use super::{World, array, at, decode, member};

fn check_binding_fields(binding: &CountBinding) -> Result<(), String> {
    let fields = [
        &binding.subject,
        &binding.actor_field,
        &binding.authority,
        &binding.principal_field,
        &binding.issuer_field,
        &binding.active_field,
        &binding.scope_field,
        &binding.authority_scope_field,
    ];
    if fields.iter().any(|name| name.trim().is_empty())
        || binding.subject == binding.authority
        || binding.actor_field == binding.scope_field
        || binding.actor_field == "status"
        || binding.scope_field == "status"
        || binding.issuer_field == binding.principal_field
        || binding.issuer_field == binding.active_field
        || binding.issuer_field == binding.authority_scope_field
        || binding.principal_field == binding.active_field
        || binding.principal_field == binding.authority_scope_field
        || binding.authority_scope_field == binding.active_field
    {
        return Err("a count needs distinct subject, authority and field bindings".into());
    }
    Ok(())
}

pub fn validate_count_contract(
    binding: &CountBinding,
    basis: DecisionBasis,
    contract: &ActionContractV2,
) -> Result<(), String> {
    check_binding_fields(binding)?;
    let implicit = binding.eligibility.is_some();
    let (size, mode) = match (basis, &binding.source) {
        (DecisionBasis::BeginCount, None) => (if implicit { 1 } else { 2 }, BindingMode::Pin),
        (DecisionBasis::RecordCount, Some(source)) => {
            if source.binding.trim().is_empty()
                || source.binding == binding.subject
                || source.binding == binding.authority
                || source.measurement_field.trim().is_empty()
                || source.key.is_empty()
                || source.key.iter().any(|(key, field)| {
                    key.trim().is_empty()
                        || field.trim().is_empty()
                        || field == "status"
                        || field == &binding.actor_field
                })
                || source.key.values().collect::<BTreeSet<_>>().len() != source.key.len()
            {
                return Err(
                    "a count needs a measured field and a distinct pinned source with a key".into(),
                );
            }
            (if implicit { 3 } else { 4 }, BindingMode::Consume)
        }
        (DecisionBasis::BeginCount, Some(_))
        | (DecisionBasis::RecordCount, None)
        | (
            DecisionBasis::BranchMandate
            | DecisionBasis::CompanyMandate
            | DecisionBasis::RecordObservation,
            _,
        ) => return Err("only a final count takes a pinned source".into()),
    };
    let bindings = &contract.bindings;
    let valid_authority = match &binding.eligibility {
        Some(ty) => bindings
            .iter()
            .all(|row| row.name != binding.authority && &row.object_type != ty),
        None => bindings
            .iter()
            .any(|row| row.name == binding.authority && row.mode == BindingMode::Pin),
    };
    let has = |name: &str, required| {
        bindings
            .iter()
            .any(|b| b.name == name && b.mode == required)
    };
    if bindings
        .first()
        .is_none_or(|first| first.name != binding.subject)
    {
        return Err("bind the count subject first".into());
    }
    if bindings.len() != size
        || bindings
            .iter()
            .map(|b| &b.name)
            .collect::<BTreeSet<_>>()
            .len()
            != size
        || bindings
            .iter()
            .map(|b| &b.object_type)
            .collect::<BTreeSet<_>>()
            .len()
            != size
        || !has(&binding.subject, mode)
        || !valid_authority
        || binding.source.as_ref().is_some_and(|source| {
            !has(&source.binding, BindingMode::Pin)
                || !bindings.iter().any(|b| b.mode == BindingMode::Produce)
        })
    {
        return Err("bind the count authority exactly once, pin the initial subject and consume it with one pinned source and one new observation on completion".into());
    }
    Ok(())
}

pub(crate) struct CountAction {
    pub binding: CountBinding,
    pub subject: String,
    pub authority: String,
    pub evidence: Option<String>,
    pub evidence_link: Option<String>,
    pub instrument: Option<String>,
}

fn param(rule: &Value) -> Result<(String, CoreType), String> {
    let rule = decode(rule)?;
    let [entry] = rule.program.body.lets.as_slice() else {
        return Err("expected one direct parameter".into());
    };
    let Op::Param { param } = &entry.op else {
        return Err("expected a direct parameter".into());
    };
    let input = rule
        .program
        .params
        .get(*param)
        .ok_or("missing count parameter")?;
    if rule.program.body.result != entry.id
        || !rule.program.tables.is_empty()
        || entry.ty != input.ty
        || (input.ty != rule.output
            && !matches!(
                (&input.ty, &rule.output),
                (CoreType::Text { .. }, CoreType::Text { .. })
            ))
        || rule.params.get(&input.name) != Some(&input.ty)
    {
        return Err("count parameter must be used unchanged".into());
    }
    Ok((input.name.clone(), input.ty.clone()))
}

fn nonnegative_measurement(ty: &CoreType) -> bool {
    matches!(ty, CoreType::Int(range) if range.lo >= 0)
        || matches!(ty, CoreType::Decimal(d) if !d.lo.0.starts_with('-'))
        || matches!(ty, CoreType::Quantity(q) if !q.amount.lo.0.starts_with('-'))
}

fn check_measurement(action: &Value, rule: &Value) -> Result<String, String> {
    let (name, ty) = param(rule)?;
    let inputs = at(action, "/inputSchema")
        .as_object()
        .ok_or("missing count input")?;
    if !nonnegative_measurement(&ty)
        || name.starts_with("__")
        || at(action, "/systemParams").get(&name).is_some()
        || inputs.get(&name) != Some(&serde_json::to_value(&ty).map_err(|e| e.to_string())?)
        || inputs
            .iter()
            .any(|(key, ty)| key != &name && at(ty, "/kind") != "text")
    {
        return Err(
            "recordCount requires a direct nonnegative numeric input and only text metadata".into(),
        );
    }
    Ok(name)
}

pub(crate) fn excluded(name: &str) -> bool {
    norn_ir::v2::review::EXCLUDED_REVIEW_EFFECTS.contains(&name)
        || matches!(
            name,
            "review" | "stateTransitions" | "quantityEffects" | "makerChecker"
        )
}

fn evidence_link(
    action: &Value,
    subject: &ResourceBinding,
    output: &ResourceBinding,
) -> Result<String, String> {
    let [edge] = array(at(action, "/linkWrites")) else {
        return Err("recordCount requires exactly one explicit observation link".into());
    };
    if at(edge, "/alias") != output.name.as_str()
        || at(edge, "/objectType") != output.object_type.as_str()
        || at(edge, "/targetBinding") != subject.name.as_str()
        || at(edge, "/targetType") != subject.object_type.as_str()
        || edge.get("rule").is_some()
        || edge.get("target").is_some()
    {
        return Err("the recorded observation must link to the consumed subject".into());
    }
    at(edge, "/link")
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "count needs a named observation link".into())
}

#[test]
fn explicit_link_cannot_also_compute_a_target() {
    let binding = |name: &str, ty: &str, mode| ResourceBinding {
        name: name.into(),
        object_type: norn_ir::ObjectTypeName(ty.into()),
        mode,
        object_id_field: None,
    };
    let subject = binding("visit", "sample.Visit", BindingMode::Consume);
    let output = binding("reading", "sample.Reading", BindingMode::Produce);
    let mut action = serde_json::json!({"linkWrites":[{
        "alias":"reading","objectType":"sample.Reading","link":"visit",
        "targetBinding":"visit","targetType":"sample.Visit"
    }]});
    assert!(evidence_link(&action, &subject, &output).is_ok());
    action["linkWrites"][0]["rule"] = serde_json::json!({});
    assert!(evidence_link(&action, &subject, &output).is_err());
}

fn check_writes(
    action: &Value,
    binding: &CountBinding,
    subject: &ResourceBinding,
    output: Option<&ResourceBinding>,
) -> Result<(), String> {
    let mut status = false;
    let mut recorded = false;
    let mut seen = BTreeSet::new();
    for write in array(at(action, "/writes")) {
        let name = at(write, "/binding")
            .as_str()
            .ok_or("missing count write binding")?;
        let prop = at(write, "/property")
            .as_str()
            .ok_or("missing count property")?;
        let rule = at(write, "/rule");
        if !seen.insert((name, prop)) {
            return Err("duplicate count write".into());
        }
        if name == subject.name && at(write, "/objectType") == subject.object_type.as_str() {
            if prop == "status" {
                let state = if output.is_some() {
                    "closed"
                } else {
                    "counting"
                };
                status = array(at(rule, "/program/body/lets")).len() == 1
                    && at(rule, "/program/body/lets/0/op/kind") == "const"
                    && at(rule, "/program/body/lets/0/op/value/kind") == "enum"
                    && at(rule, "/program/body/lets/0/op/value/value") == state;
            } else if prop == binding.actor_field && output.is_none() {
                let (actor, ty) = param(rule)?;
                recorded = actor == "__norn_actor_id"
                    && matches!(ty, CoreType::Text { .. })
                    && at(action, "/systemParams/__norn_actor_id/kind") == "text";
            } else {
                return Err("count cannot change another subject property".into());
            }
        } else if let (Some(producer), Some(source)) = (output, &binding.source)
            && name == producer.name
            && at(write, "/objectType") == producer.object_type.as_str()
        {
            if prop == source.measurement_field {
                let input = check_measurement(action, rule)?;
                evidence::check(action, binding, &input)?;
                recorded = true;
            }
        } else {
            return Err("count cannot change another object".into());
        }
    }
    if !status || !recorded {
        return Err("count needs its constant state and authenticated stamp or measurement".into());
    }
    Ok(())
}

pub(crate) fn declaration(action: &Value, basis: DecisionBasis) -> Result<CountAction, String> {
    let contract: ActionContractV2 =
        serde_json::from_value(at(action, "/contract").clone()).map_err(|e| e.to_string())?;
    let binding: CountBinding =
        serde_json::from_value(at(action, "/countBinding").clone()).map_err(|e| e.to_string())?;
    validate_count_contract(&binding, basis, &contract)?;
    if action.as_object().is_none_or(|fields| {
        fields.keys().any(|name| {
            excluded(name) && !(name == "linkWrites" && basis == DecisionBasis::RecordCount)
        })
    }) {
        return Err("count cannot carry additional effects".into());
    }
    let resolve = |name: &str| {
        contract
            .bindings
            .iter()
            .find(|row| row.name == name)
            .ok_or("unknown count binding")
    };
    let subject = resolve(&binding.subject)?;
    let authority = match &binding.eligibility {
        Some(ty) => ty.as_str(),
        None => resolve(&binding.authority)?.object_type.as_str(),
    }
    .to_owned();
    let output = contract
        .bindings
        .iter()
        .find(|row| row.mode == BindingMode::Produce);
    let evidence_link = output
        .map(|producer| evidence_link(action, subject, producer))
        .transpose()?;
    if output.is_none()
        && action
            .get("inputSchema")
            .is_some_and(|schema| !schema.as_object().is_some_and(serde_json::Map::is_empty))
    {
        return Err("beginCount takes no caller input".into());
    }
    check_writes(action, &binding, subject, output)?;
    let instrument = binding
        .source
        .as_ref()
        .map(|source| resolve(&source.binding))
        .transpose()?;
    Ok(CountAction {
        binding,
        subject: subject.object_type.as_str().to_owned(),
        authority,
        instrument: instrument.map(|row| row.object_type.as_str().to_owned()),
        evidence: output.map(|row| row.object_type.as_str().to_owned()),
        evidence_link,
    })
}

pub(super) fn check(
    world: &World,
    action: &Value,
    basis: DecisionBasis,
    catalog: &crate::EffectiveCatalog,
) -> Result<(), String> {
    let count = declaration(action, basis)?;
    let binding = &count.binding;
    let field = |ty: &str, name: &str, kind: &str| {
        let obj = world
            .objects
            .get(ty)
            .ok_or_else(|| format!("count needs a V2 declaration for {ty}"))?;
        eligibility::field(obj, name, kind)
    };
    field(&count.subject, "status", "enum")?;
    field(&count.subject, &binding.actor_field, "text")?;
    field(&count.subject, &binding.scope_field, "text")?;
    let authority = world
        .objects
        .get(&count.authority)
        .ok_or("unknown count authority")?;
    if binding.eligibility.is_some() {
        let owner = check_owner(catalog, authority)?;
        let subject = world
            .objects
            .get(&count.subject)
            .ok_or("unknown count subject")?;
        let keys = binding
            .source
            .iter()
            .flat_map(|source| source.key.values())
            .map(String::as_str);
        eligibility::unmarked(
            catalog,
            subject,
            [
                owner.subject_company_field.as_str(),
                &owner.subject_branch_field,
                &owner.actor_field,
                "status",
            ]
            .into_iter()
            .chain(keys),
        )?;
        let contract =
            serde_json::from_value(at(action, "/contract").clone()).map_err(|e| e.to_string())?;
        if !owner.permits(&contract, basis, binding) {
            return Err("the authority did not admit this count action and subject".into());
        }
        field(&count.subject, &owner.subject_company_field, "text")?;
        if binding.source.as_ref().is_some_and(|source| {
            [&owner.subject_company_field, &owner.subject_branch_field]
                .into_iter()
                .any(|key| !source.key.values().any(|bound| bound == key))
        }) {
            return Err(
                "recordCount must match company and branch in the measurement source key".into(),
            );
        }
    } else {
        eligibility::active(authority, &binding.active_field)?;
        field(&count.authority, &binding.principal_field, "text")?;
        field(&count.authority, &binding.issuer_field, "text")?;
        field(&count.authority, &binding.authority_scope_field, "text")?;
    }
    if let (Some(source), Some(instrument)) = (&binding.source, &count.instrument) {
        let observation = count
            .evidence
            .as_ref()
            .and_then(|ty| world.objects.get(ty))
            .ok_or("count evidence needs a V2 declaration")?;
        let measure = member(at(observation, "/properties"), &source.measurement_field);
        let ty = serde_json::from_value(at(measure, "/type").clone()).map_err(|e| e.to_string())?;
        if !array(at(observation, "/markings")).is_empty()
            || !array(at(measure, "/markings")).is_empty()
            || !nonnegative_measurement(&ty)
        {
            return Err("count evidence needs a public subject link and an unmarked nonnegative measurement".into());
        }
        for (src, dest) in &source.key {
            field(instrument, src, "text")?;
            field(&count.subject, dest, "text")?;
        }
    }
    Ok(())
}
