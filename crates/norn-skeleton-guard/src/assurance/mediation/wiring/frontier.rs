use super::{fail, parse};
use crate::Violation;
use std::path::Path;

const DECISION: &str = "crates/norn-checker/src/decision.rs";
const TAIL: &str = "{
    let objectives = goal
        .alternatives
        .iter()
        .enumerate()
        .filter_map(|(i, alternative)| score(goal, &scores, i, alternative))
        .map(Objective::from)
        .collect::<Vec<_>>();
    result.feasible = u16::try_from(objectives.len()).map_err(|_error| Blocker::InvalidGoal)?;
    result.frontier = objectives
        .iter()
        .enumerate()
        .filter(|(index, _)| frontier_core::is_nondominated(&objectives, *index))
        .map(|(_, objective)| (*objective).into())
        .collect();
    if result.feasible == 0 {
        result.blocker = Some(Blocker::NoFeasiblePlan);
    }
    Ok(result)
}";

fn evaluate_frontier(file: &syn::File) -> bool {
    let mut found = Vec::new();
    for item in &file.items {
        let syn::Item::Impl(item) = item else {
            continue;
        };
        if item.trait_.is_some()
            || !matches!(&*item.self_ty, syn::Type::Path(ty) if ty.path.is_ident("DecisionCache"))
        {
            continue;
        }
        for member in &item.items {
            if let syn::ImplItem::Fn(method) = member
                && method.sig.ident == "evaluate"
            {
                found.push(&method.block);
            }
        }
    }
    matches!(found.as_slice(), [block] if syn::parse_str::<syn::Block>(TAIL)
        .is_ok_and(|wanted| block.stmts.ends_with(&wanted.stmts)))
}

fn maps_fields(file: &syn::File, source: &str, target: &str, value: &str) -> bool {
    let expected = format!(
        "impl From<{source}> for {target} {{
        fn from({value}: {source}) -> Self {{
            Self {{
                index: {value}.index,
                cost: {value}.cost,
                changes: {value}.changes,
                uncovered: {value}.uncovered,
                worst_shortfall: {value}.worst_shortfall,
                covered_paths: {value}.covered_paths,
            }}
        }}
    }}"
    );
    syn::parse_str::<syn::Item>(&expected).is_ok_and(|item| file.items.contains(&item))
}

fn valid(file: &syn::File) -> bool {
    let modules: Vec<_> = file
        .items
        .iter()
        .filter_map(|item| {
            let syn::Item::Mod(module) = item else {
                return None;
            };
            (module.ident == "frontier_core").then_some(module)
        })
        .collect();
    matches!(modules.as_slice(), [module] if module.content.is_none() && module.attrs.is_empty())
        && syn::parse_str::<syn::Item>("use frontier_core::Objective;")
            .is_ok_and(|item| file.items.contains(&item))
        && maps_fields(file, "Alternative", "Objective", "alternative")
        && maps_fields(file, "Objective", "Alternative", "objective")
        && evaluate_frontier(file)
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    if !valid(&parse(root, DECISION)?) {
        fail(
            findings,
            "capacity Pareto frontier",
            "the submitted scores, all objective fields and returned alternatives must stay connected to the checked frontier core",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::valid;

    #[test]
    fn production_frontier_stays_bound_to_the_checked_objectives_and_output() {
        let source = include_str!("../../../../../../crates/norn-checker/src/decision.rs");
        assert!(valid(&parsed(source)));
        for (old, new) in [
            (
                "mod frontier_core;",
                "#[path = \"other.rs\"] mod frontier_core;",
            ),
            ("cost: alternative.cost,", "cost: alternative.changes,"),
            ("index: objective.index,", "index: 0,"),
            (
                "covered_paths: objective.covered_paths,",
                "covered_paths: 0,",
            ),
            (
                "score(goal, &scores, i, alternative)",
                "score(goal, &scores, 0, alternative)",
            ),
            (
                "frontier_core::is_nondominated(&objectives, *index)",
                "frontier_core::is_nondominated(&objectives, 0)",
            ),
            (
                "if result.feasible == 0 {",
                "result.frontier.clear(); if result.feasible == 0 {",
            ),
        ] {
            let mutant = source.replacen(old, new, 1);
            assert_ne!(source, mutant, "the mutation site must exist");
            assert!(
                !valid(&parsed(&mutant)),
                "accepted capacity-frontier fault: {old}"
            );
        }
    }
}
