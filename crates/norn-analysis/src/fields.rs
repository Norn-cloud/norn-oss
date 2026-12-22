use std::collections::BTreeSet;

use norn_ir::v2::analysis::{Amount, AnalysisGoal, Compared, OptimiseGoal, Scope, Term};

fn amount(amount: &Amount) -> Option<&str> {
    match amount {
        Amount::Column { column } => Some(column),
        Amount::Value { .. } => None,
    }
}

fn terms(terms: &[Term]) -> impl Iterator<Item = &str> {
    terms.iter().filter_map(|term| match term {
        Term::Choice { per_unit } => amount(per_unit),
        Term::Change { .. } => None,
    })
}

fn optimise(goal: &OptimiseGoal) -> Vec<&str> {
    let mut out = vec![goal.key.as_str()];
    out.extend(goal.currency.as_deref());
    out.extend(amount(&goal.choices.min));
    out.extend(amount(&goal.choices.max));
    out.extend(goal.choices.current.as_deref());
    out.extend(goal.choices.pinned.as_deref());
    out.extend(terms(&goal.aim.terms));
    out.extend(goal.trade_off.iter().flat_map(|aim| terms(&aim.terms)));
    for limit in &goal.limits {
        out.extend(terms(&limit.terms));
        out.extend(amount(&limit.amount));
        match &limit.scope {
            Scope::Matching { column, .. } | Scope::EachGroup { column } => out.push(column),
            Scope::All | Scope::EachRow => {}
        }
    }
    out
}

#[must_use]
pub fn fields(goal: &AnalysisGoal) -> Vec<String> {
    let used = match goal {
        AnalysisGoal::Optimise(goal) => optimise(goal),
        AnalysisGoal::Forecast(goal) => [goal.period.as_str(), &goal.measure]
            .into_iter()
            .chain(goal.currency.as_deref())
            .chain(goal.known_at.as_deref())
            .collect(),
        AnalysisGoal::Unusual(goal) => [goal.key.as_str(), &goal.measure]
            .into_iter()
            .chain(goal.currency.as_deref())
            .collect(),
        AnalysisGoal::Variance(goal) => {
            let compared: Vec<&str> = match &goal.compared {
                Compared::Total { before, after } => vec![before, after],
                Compared::PriceQuantity { before, after } => vec![
                    &before.price,
                    &before.quantity,
                    &after.price,
                    &after.quantity,
                ],
            };
            compared
                .into_iter()
                .chain(goal.currency.as_deref())
                .chain(goal.fields.iter().map(String::as_str))
                .collect()
        }
        AnalysisGoal::HowLong(goal) => vec![&goal.key, &goal.started, &goal.ended],
        AnalysisGoal::Process(goal) => vec![&goal.lifecycle],
    };
    used.into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
