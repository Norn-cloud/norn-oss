use std::collections::BTreeMap;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_core::Date;
use norn_ir::RuntimeValue;
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::decision::DecisionBasis;
use norn_ir::v2::label::LabelSet;

use super::super::types::ActionPrincipalInputs;
use super::rules::{ActionDecl, V2Policy};
use super::stored::Stored;
use super::{ActionCall, Bound, JsonObject, Refused, typed};
use crate::cell_host::{LinkMutation, LinkWrite};
use crate::refusal::RefusalCategory;

trait Fields {
    fn field(&self, name: &str) -> Option<&RuntimeValue>;
}

impl Fields for JsonObject {
    fn field(&self, name: &str) -> Option<&RuntimeValue> {
        self.get(name)
    }
}

impl Fields for Stored {
    fn field(&self, name: &str) -> Option<&RuntimeValue> {
        self.decides(name)
    }
}

fn existing(row: &Bound) -> Option<&Stored> {
    row.state.exists().then_some(&row.state)
}

fn text<'a>(values: &'a impl Fields, key: &str) -> Option<&'a str> {
    let RuntimeValue::String(value) = values.field(key)? else {
        return None;
    };
    (!value.is_empty() && value.trim() == value && value != "*").then_some(value)
}

pub(super) fn decides_on_unmarked<X>(
    decl: &ActionDecl,
    policy: &V2Policy,
    labels: &LabelCatalog,
) -> Result<(), Refused<X>> {
    let read = decl
        .decision_basis
        .into_iter()
        .flat_map(|basis| basis.deciding_fields(&decl.contract, decl.count_binding.as_ref()));
    for (object_type, name) in read {
        let label = policy.label(labels, object_type, name);
        if !labels.flows_to(&label, &LabelSet::default()) {
            return Err(typed(
                "ifc.v2.flow",
                RefusalCategory::Permission,
                "a decision cannot read a marked field",
            ));
        }
    }
    Ok(())
}

pub(super) fn count(
    basis: DecisionBasis,
    decl: &ActionDecl,
    call: &ActionCall<'_>,
    bound: &[Bound],
) -> Option<ActionPrincipalInputs> {
    if !basis.is_count() {
        return None;
    }
    let binding = decl.count_binding.as_ref()?;
    norn_checker::v2_ext::validate_count_contract(binding, basis, &decl.contract).ok()?;
    let subject = bound.iter().find(|row| row.name == binding.subject)?;
    let authority = bound.iter().find(|row| row.name == binding.authority)?;
    if basis == DecisionBasis::BeginCount
        && bound.first().is_none_or(|row| row.name != binding.subject)
    {
        return None;
    }
    let subject_values = existing(subject)?;
    let authority_values = existing(authority)?;
    if text(authority_values, &binding.active_field)? != "active"
        || text(authority_values, &binding.principal_field)? != call.actor
        || text(authority_values, &binding.issuer_field)? == call.actor
    {
        return None;
    }
    let subject_scope = text(subject_values, &binding.scope_field)?;
    if text(authority_values, &binding.authority_scope_field)? != subject_scope {
        return None;
    }
    let mut values = BTreeMap::from([
        ("decisionBasis".to_owned(), RuntimeValue::from(basis.name())),
        (
            "policy".to_owned(),
            RuntimeValue::from(decl.access.clone()?),
        ),
        (
            "subjectVersion".to_owned(),
            RuntimeValue::from(subject.state.version.0.to_string()),
        ),
        (
            "authorityVersion".to_owned(),
            RuntimeValue::from(authority.state.version.0.to_string()),
        ),
    ]);
    if basis == DecisionBasis::RecordCount {
        if text(subject_values, &binding.actor_field)? != call.actor {
            return None;
        }
        let source_config = binding.source.as_ref()?;
        let source = bound.iter().find(|row| row.name == source_config.binding)?;
        let source_values = existing(source)?;
        values.insert(
            "sourceVersion".into(),
            RuntimeValue::from(source.state.version.0.to_string()),
        );
        for (source_field, subject_field) in &source_config.key {
            if text(source_values, source_field)? != text(subject_values, subject_field)? {
                return None;
            }
        }
    }
    Some(ActionPrincipalInputs { values })
}

pub(super) fn count_status(basis: DecisionBasis, decl: &ActionDecl, bound: &[Bound]) -> Option<()> {
    let binding = decl.count_binding.as_ref()?;
    let subject = bound.iter().find(|row| row.name == binding.subject)?;
    let values = existing(subject)?;
    let expected = match basis {
        DecisionBasis::BeginCount => {
            if !decl.input_schema.is_empty() || binding.source.is_some() {
                return None;
            }
            "open"
        }
        DecisionBasis::RecordCount => "counting",
        DecisionBasis::CompanyMandate
        | DecisionBasis::BranchMandate
        | DecisionBasis::RecordObservation => return None,
    };
    (text(values, "status")? == expected).then_some(())
}

pub(super) fn count_links(
    basis: DecisionBasis,
    decl: &ActionDecl,
    bound: &[Bound],
    links: &[LinkWrite],
) -> Option<()> {
    let binding = decl.count_binding.as_ref()?;
    match basis {
        DecisionBasis::BeginCount => links.is_empty().then_some(()),
        DecisionBasis::RecordCount => {
            let subject = bound.iter().find(|row| row.name == binding.subject)?;
            let producer = decl
                .contract
                .bindings
                .iter()
                .find(|row| row.mode == BindingMode::Produce)?;
            let source = bound.iter().find(|row| row.name == producer.name)?;
            links
                .first()
                .is_some_and(|link| {
                    links.len() == 1
                        && link.key.source == source.key
                        && link.key.target == subject.key
                        && matches!(&link.mutation, LinkMutation::Add { .. })
                })
                .then_some(())
        }
        DecisionBasis::CompanyMandate
        | DecisionBasis::BranchMandate
        | DecisionBasis::RecordObservation => None,
    }
}

pub(super) fn count_writes(
    basis: DecisionBasis,
    decl: &ActionDecl,
    changed: &BTreeMap<String, JsonObject>,
    actor: &str,
) -> Option<()> {
    let binding = decl.count_binding.as_ref()?;
    let status = |values: &JsonObject, expected: &str| matches!(values.get("status"), Some(RuntimeValue::String(value)) if value == expected);
    let subject = changed.get(&binding.subject)?;
    match basis {
        DecisionBasis::BeginCount => {
            if changed.len() != 1
                || subject.len() != 2
                || !status(subject, "counting")
                || text(subject, &binding.actor_field)? != actor
            {
                return None;
            }
        }
        DecisionBasis::RecordCount => {
            let source = binding.source.as_ref()?;
            let producer = decl
                .contract
                .bindings
                .iter()
                .find(|row| row.mode == BindingMode::Produce)?;
            let measurement = changed
                .get(&producer.name)?
                .get(&source.measurement_field)?;
            if changed.len() != 2
                || subject.len() != 1
                || !status(subject, "closed")
                || !numeric(measurement)
            {
                return None;
            }
        }
        DecisionBasis::CompanyMandate
        | DecisionBasis::BranchMandate
        | DecisionBasis::RecordObservation => return None,
    }
    Some(())
}

fn numeric(value: &RuntimeValue) -> bool {
    match value {
        RuntimeValue::Number(value) => value.is_integer() && *value >= norn_ir::Decimal::ZERO,
        RuntimeValue::String(value) => {
            !value.starts_with('-') && norn_ir::Decimal::is_wire_decimal(value)
        }
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => false,
    }
}

pub(super) fn evidence(
    basis: DecisionBasis,
    decl: &ActionDecl,
    call: &ActionCall<'_>,
    bound: &[Bound],
    today: Date,
) -> Option<ActionPrincipalInputs> {
    let subject = bound.first()?;
    let [write] = decl.writes.as_slice() else {
        return None;
    };
    if bound.iter().any(|b| b.mode != BindingMode::Pin)
        || write.binding != subject.name
        || write.property.as_str() != "status"
        || decl.review.is_some()
        || decl.confidential_outcome.is_some()
    {
        return None;
    }
    let mut values = BTreeMap::from([
        (
            "decisionBasis".to_owned(),
            RuntimeValue::String(basis.name().to_owned()),
        ),
        (
            "subjectVersion".to_owned(),
            RuntimeValue::String(subject.state.version.0.to_string()),
        ),
        (
            "policy".to_owned(),
            RuntimeValue::String(decl.access.clone()?),
        ),
    ]);
    if basis == DecisionBasis::RecordObservation {
        return (bound.len() == 1).then_some(ActionPrincipalInputs { values });
    }
    let [_, mandate] = bound else {
        return None;
    };
    if mandate.name != "mandate" || subject.key.object_type == mandate.key.object_type {
        return None;
    }
    let row = existing(subject)?;
    let grant = existing(mandate)?;
    let (company, branch) = active_scope(
        basis,
        row,
        grant,
        &call.actor,
        &call.action.action_id,
        today,
    )?;
    if let Some(branch) = branch {
        values.insert("branch_id".into(), RuntimeValue::String(branch.into()));
    }
    for (field, value) in [
        ("mandate_org", call.scope.get("orgId")?.as_str()),
        ("mandate_env", call.scope.get("environmentId")?.as_str()),
        ("mandate_type", mandate.key.object_type.as_str()),
        ("mandate_id", mandate.key.key.as_str()),
        ("mandate_action", call.action.action_id.as_str()),
        ("company_id", company),
    ] {
        values.insert(field.to_owned(), RuntimeValue::String(value.to_owned()));
    }
    values.insert(
        "mandate_version".into(),
        RuntimeValue::String(mandate.state.version.0.to_string()),
    );
    Some(ActionPrincipalInputs { values })
}

fn active_scope<'a>(
    basis: DecisionBasis,
    row: &'a impl Fields,
    grant: &impl Fields,
    actor: &str,
    action: &str,
    today: Date,
) -> Option<(&'a str, Option<&'a str>)> {
    let company = text(row, "company_id")?;
    if text(grant, "principal_id")? != actor
        || text(grant, "company_id")? != company
        || text(grant, "action_id")? != action
        || text(grant, "grant_state")? != "active"
        || Date::parse(text(grant, "valid_from")?)? > today
        || Date::parse(text(grant, "valid_until")?)? <= today
    {
        return None;
    }
    if basis == DecisionBasis::BranchMandate {
        let branch = text(row, "branch_id")?;
        if text(grant, "branch_id")? != branch {
            return None;
        }
        return Some((company, Some(branch)));
    } else if !matches!(grant.field("branch_id"), None | Some(RuntimeValue::Null)) {
        return None;
    }

    Some((company, None))
}

#[cfg(test)]
mod tests {
    use super::{Date, DecisionBasis, JsonObject, RuntimeValue, active_scope, numeric};

    #[test]
    fn count_measurement_accepts_decimal_wire_values() {
        assert!(numeric(&RuntimeValue::String("150.00".into())));
        assert!(numeric(&RuntimeValue::String("0.00".into())));
        assert!(!numeric(&RuntimeValue::String("-1.00".into())));
        assert!(numeric(&RuntimeValue::from(2_i64)));
        assert!(!numeric(&RuntimeValue::from(-1_i64)));
        assert!(!numeric(&RuntimeValue::String("not-a-number".into())));
        assert!(!numeric(&RuntimeValue::Null));
    }

    #[test]
    fn grant_window_is_half_open_and_bound_to_the_actual_subject() -> Result<(), String> {
        let mut grant: JsonObject = [
            ("principal_id", "user:1"),
            ("action_id", "sample.finish"),
            ("grant_state", "active"),
            ("company_id", "a"),
            ("branch_id", "north"),
            ("valid_from", "2026-01-01"),
            ("valid_until", "2026-02-01"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), RuntimeValue::String(v.to_owned())))
        .collect();
        let row = grant.clone();
        let day = Date::parse("2026-01-01").ok_or("day")?;
        let permits = |grant: &JsonObject| {
            active_scope(
                DecisionBasis::BranchMandate,
                &row,
                grant,
                "user:1",
                "sample.finish",
                day,
            )
            .is_some()
        };
        assert!(permits(&grant));
        for (key, bad) in [
            ("principal_id", "user:2"),
            ("action_id", "sample.other"),
            ("grant_state", "revoked"),
            ("company_id", "b"),
            ("branch_id", "south"),
            ("valid_from", "2026-01-02"),
            ("valid_until", "2026-01-01"),
        ] {
            let mut other = grant.clone();
            other.insert(key.into(), RuntimeValue::String(bad.into()));
            assert!(!permits(&other));
        }
        assert!(
            active_scope(
                DecisionBasis::CompanyMandate,
                &row,
                &grant,
                "user:1",
                "sample.finish",
                day
            )
            .is_none()
        );
        for (value, allowed) in [
            (RuntimeValue::Null, true),
            (RuntimeValue::String(String::new()), false),
        ] {
            grant.insert("branch_id".into(), value);
            assert!(!permits(&grant));
            assert_eq!(
                active_scope(
                    DecisionBasis::CompanyMandate,
                    &row,
                    &grant,
                    "user:1",
                    "sample.finish",
                    day
                )
                .is_some(),
                allowed
            );
        }
        grant.remove("branch_id");
        assert!(!permits(&grant));
        assert!(
            active_scope(
                DecisionBasis::CompanyMandate,
                &row,
                &grant,
                "user:1",
                "sample.finish",
                day
            )
            .is_some()
        );
        Ok(())
    }
}
