//! Independent finite reference for the constitution one-create profile.
use super::{Result, field, require};
use serde_json::Value;

fn violations(mutant: bool, invariant: &str) -> impl Iterator<Item = [i64; 3]> + '_ {
    (2..=12).flat_map(move |input| {
        (1..=input).filter_map(move |output| {
            let loss = if mutant { 0 } else { input - output };
            let balanced = input == output + loss;
            (balanced == (invariant == "unreachable")).then_some([input, loss, output])
        })
    })
}

pub(super) fn check(job: &Value, report: &Value) -> Result<()> {
    let (label, index) = field(job, "key")?.split_once('-').ok_or("job key")?;
    let (step, invariant) = match index {
        "0" => ("idle", "law"),
        "1" => ("step", "unreachable"),
        "3" => ("step", "law"),
        _ => return Err("unknown constitution goal".into()),
    };
    require(
        job["step"] == step
            && job["invariant"] == invariant
            && job["expectedStates"] == 78
            && job["seed"] == 0,
        "unexpected one-create job",
    )?;
    let mut witnesses = violations(label == "mutant", invariant).peekable();
    if step == "idle" || witnesses.peek().is_none() {
        return require(
            report["status"] == "ok" && report["trace"].is_null(),
            "unexpected counterexample",
        );
    }
    let state = &report["trace"][1]["state"];
    let amount = |key: &str| state[key].as_i64().ok_or("missing witness amount");
    let actual = [amount("v1")?, amount("v2")?, amount("v3")?];
    require(
        report["status"] == "violation" && witnesses.any(|w| w == actual),
        "witness outside the independently enumerated transitions",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn assert_differential(mutant: bool) {
        let good: BTreeSet<_> = violations(mutant, "unreachable").collect();
        let bad: BTreeSet<_> = violations(mutant, "law").collect();
        assert_eq!(good.len() + bad.len(), 77);
        assert_eq!(bad.len(), if mutant { 66 } else { 0 });
        for input in 1..=13 {
            for output in 0..=13 {
                for loss in -1..=13 {
                    let allowed = (2..=12).contains(&input)
                        && (1..=input).contains(&output)
                        && if mutant {
                            loss == 0
                        } else {
                            loss + output == input
                        };
                    let state = [input, loss, output];
                    assert_eq!(good.contains(&state), allowed && input == loss + output);
                    assert_eq!(bad.contains(&state), allowed && input != loss + output);
                }
            }
        }
    }

    #[test]
    fn exact_partition_of_profile_and_outside_neighbors() {
        for mutant in [false, true] {
            assert_differential(mutant);
        }
    }
}
