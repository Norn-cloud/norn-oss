use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::baseline_shrink::{base_blob, required_base_file};
use crate::workspace_policy::read;
use crate::{Violation, violation};

use super::{CORE_LAWS, hash};

pub(super) const POLICY: &str = "crates/norn-checker/src/proof_policy.json";
pub(super) const PAGE: &str = "verification/engine/PROMISES.md";
pub(super) const AUDIT: &str = "verification/assurance/Audit.lean";
pub(super) const DEFINITIONS: [&str; 6] = [
    super::domains::INTERFACES,
    POLICY,
    "verification/assurance/Semantics.lean",
    "verification/assurance/Interfaces.lean",
    "verification/assurance/Specification.lean",
    "verification/assurance/Rules.lean",
];
const GOALS: [(&str, &str, &str); 5] = [
    (
        "admission-soundness",
        "admission_soundness",
        "AdmissionSoundness",
    ),
    (
        "execution-refinement",
        "execution_refinement",
        "ExecutionRefinement",
    ),
    (
        "information-flow",
        "observer_noninterference",
        "ObserverNoninterference",
    ),
    (
        "feature-completeness",
        "feature_completeness",
        "FeatureCompleteness",
    ),
    ("progress", "accepted_progress", "AcceptedProgress"),
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Law {
    theorem: String,
    domain: String,
    #[serde(default)]
    promise: String,
    #[serde(default)]
    counterexample: String,
    requires: BTreeSet<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    format: String,
    pub(super) minimum: String,
    laws: BTreeMap<String, Law>,
}

impl Policy {
    fn parse(raw: &str, audit: &str, page: &str) -> Result<Self, String> {
        let policy: Self = serde_json::from_str(raw).map_err(|e| format!("{POLICY}: {e}"))?;
        if policy.format != "norn/proof-policy@2"
            || policy.minimum != "unbounded-composition"
            || policy.laws.len() != GOALS.len()
        {
            return Err(format!(
                "{POLICY}: all five unbounded guarantees are required"
            ));
        }
        let mut required = BTreeSet::new();
        for (id, theorem, goal) in GOALS {
            let law = policy
                .laws
                .get(id)
                .ok_or_else(|| format!("{POLICY}: missing {id}"))?;
            let ty = format!("example (m : Engine) : {goal}Rules m → m.{goal} := {theorem}");
            let axioms = format!("#print axioms Norn.Assurance.{theorem}");
            if law.theorem != theorem
                || law.domain.trim().is_empty()
                || law.promise.trim().is_empty()
                || law.counterexample.trim().is_empty()
                || law.requires.is_empty()
                || !audit.lines().any(|line| line == ty)
                || !audit.lines().any(|line| line == axioms)
            {
                return Err(format!(
                    "{POLICY}: missing theorem type or dependencies for {id}"
                ));
            }
            required.extend(law.requires.iter().map(String::as_str));
        }
        if required != CORE_LAWS.iter().copied().collect() {
            return Err(format!(
                "{POLICY}: journey obligations and required laws disagree"
            ));
        }
        if !review_rows(page, &policy) {
            return Err(format!("{PAGE}: promise rows differ from {POLICY}"));
        }
        Ok(policy)
    }

    pub(super) fn load(root: &Path) -> Result<Self, String> {
        let page = read(&root.join(PAGE))?;
        Self::parse(&read(&root.join(POLICY))?, &read(&root.join(AUDIT))?, &page)
    }

    pub(super) fn compare(
        &self,
        root: &Path,
        commit: &str,
        findings: &mut Vec<Violation>,
    ) -> Result<(), String> {
        let previous = required_base_file(root, commit, POLICY)?;
        let old: Self = serde_json::from_str(&previous).map_err(|e| e.to_string())?;
        for (id, law) in old.laws {
            if !self.laws.get(&id).is_some_and(|new| {
                new.theorem == law.theorem && law.requires.is_subset(&new.requires)
            }) {
                findings.push(violation(
                    "weakened-proof-policy",
                    format!("{POLICY}: {id}"),
                ));
            }
        }
        let page = read(&root.join(PAGE))?;
        if same_words(&required_base_file(root, commit, PAGE)?, &page) {
            for path in DEFINITIONS {
                let current = read(&root.join(path))?;
                let changed = base_blob(root, commit, path)?
                    .is_none_or(|previous| !same_definition(path, &previous, &current));
                if changed {
                    findings.push(violation(
                        "unreviewed-proof-statement",
                        format!("{path} changes the proof boundary. Describe the change in {PAGE}"),
                    ));
                }
            }
        }
        Ok(())
    }
}

fn review_rows(page: &str, policy: &Policy) -> bool {
    let mut rows = BTreeMap::new();
    for row in page.lines().filter(|s| s.starts_with("| `")) {
        let Some(row) = row.strip_prefix("| `").and_then(|r| r.strip_suffix(" |")) else {
            return false;
        };
        let Some((id, cells)) = row.split_once("` | ") else {
            return false;
        };
        let Some((promise, counterexample)) = cells.split_once(" | ") else {
            return false;
        };
        if promise.contains('|')
            || counterexample.contains('|')
            || rows
                .insert(id, (promise.trim(), counterexample.trim()))
                .is_some()
        {
            return false;
        }
    }
    rows.len() == GOALS.len()
        && GOALS.iter().all(|(id, _, _)| {
            let Some(law) = policy.laws.get(*id) else {
                return false;
            };
            rows.get(id).is_some_and(|(promise, counterexample)| {
                *promise == law.promise && *counterexample == law.counterexample
            })
        })
}

fn same_words(before: &str, after: &str) -> bool {
    before.split_whitespace().eq(after.split_whitespace())
}

fn same_definition(path: &str, before: &str, after: &str) -> bool {
    if path == super::domains::INTERFACES {
        match (
            toml::from_str::<toml::Value>(before),
            toml::from_str::<toml::Value>(after),
        ) {
            (Ok(before), Ok(after)) => before == after,
            _ => false,
        }
    } else {
        before == after
    }
}

pub(super) fn inputs(root: &Path) -> Result<BTreeMap<&'static str, String>, String> {
    DEFINITIONS
        .into_iter()
        .chain([AUDIT, PAGE])
        .map(|path| {
            let bytes = std::fs::read(root.join(path)).map_err(|e| format!("{path}: {e}"))?;
            Ok((path, hash(bytes)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Policy, same_definition, same_words};

    #[test]
    fn each_promise_needs_its_own_law_and_counterexample() {
        let page = include_str!("../../../../verification/engine/PROMISES.md");
        let policy = include_str!("../../../norn-checker/src/proof_policy.json");
        let audit = include_str!("../../../../verification/assurance/Audit.lean");
        assert!(Policy::parse(policy, audit, page).is_ok());
        assert!(
            Policy::parse(
                policy,
                audit,
                &page.replace("`progress`", "`information-flow`")
            )
            .is_err()
        );
        assert!(
            Policy::parse(
                policy,
                audit,
                &page.replace(
                    "Accept a certificate issued for a different program.",
                    "Accept any certificate."
                )
            )
            .is_err()
        );
        assert!(
            Policy::parse(
                policy,
                audit,
                &page.replace("`information-flow`", "`irrelevant`")
            )
            .is_err()
        );
    }

    #[test]
    fn unrelated_theorems_and_bounded_domains_do_not_meet_the_policy() {
        let policy = include_str!("../../../norn-checker/src/proof_policy.json");
        let audit = include_str!("../../../../verification/assurance/Audit.lean");
        let page = include_str!("../../../../verification/engine/PROMISES.md");
        assert!(Policy::parse(policy, audit, page).is_ok());
        for mutation in [
            policy.replace("unbounded-composition", "exhaustive-finite"),
            policy.replace("observer_noninterference", "refinement_preserves_history"),
            policy.replace("positive-witness", "forbidden-journey"),
            policy.replace("admission-soundness", "version-increases"),
        ] {
            assert!(Policy::parse(&mutation, audit, page).is_err());
        }
        let weaker = audit.replace(
            "Rules m → m.FeatureCompleteness",
            "False → m.FeatureCompleteness",
        );
        assert!(Policy::parse(policy, &weaker, page).is_err());
        assert!(same_words("One promise", "\nOne   promise  "));
    }

    #[test]
    fn interface_review_compares_toml_meaning_and_keeps_other_files_exact() {
        let before = "version = 1\n\n[links]\n\"source->checker\" = { handoff = \"source checks IR\", provides = [\"admission\"], consumed_by = [\"validation\"] }\n";
        let reformatted = "version=1\n[links]\n\"source->checker\"={consumed_by=[\"validation\"],provides=[\"admission\"],handoff=\"source checks IR\"}\n";
        let changed = reformatted.replace("source checks IR", "source emits IR");
        assert!(same_definition(
            super::super::domains::INTERFACES,
            before,
            reformatted
        ));
        assert!(!same_definition(
            super::super::domains::INTERFACES,
            before,
            &changed
        ));
        assert!(!same_definition(
            "verification/assurance/Rules.lean",
            "a b",
            "a\nb"
        ));
        assert!(!same_definition(
            super::super::domains::INTERFACES,
            "version = 1\n[links",
            "version = 1\n[links"
        ));
    }
}
