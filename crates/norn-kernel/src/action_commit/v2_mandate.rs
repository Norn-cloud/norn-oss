use std::collections::BTreeMap;

use norn_core::Date;
use norn_ir::RuntimeValue;
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::decision::DecisionBasis;

use super::super::types::ActionPrincipalInputs;
use super::{ActionCall, Bound, JsonObject, rules::ActionDecl};

fn text<'a>(values: &'a JsonObject, key: &str) -> Option<&'a str> {
    match values.get(key)? {
        RuntimeValue::String(value)
            if !value.trim().is_empty() && value.trim() == value && value != "*" =>
        {
            Some(value)
        }
        _ => None,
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
    let row = subject.state.values.as_ref()?;
    let grant = mandate.state.values.as_ref()?;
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
    row: &'a JsonObject,
    grant: &JsonObject,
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
    } else if !matches!(grant.get("branch_id"), None | Some(RuntimeValue::Null)) {
        return None;
    }

    Some((company, None))
}

#[cfg(test)]
mod tests {
    use super::{Date, DecisionBasis, JsonObject, RuntimeValue, active_scope};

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
