use std::collections::BTreeSet;

use norn_ir::v2::core::{CoreProgram, Op};
use norn_ir::{ArtifactEnvelope, ArtifactKind, Invariant};
use serde_json::Value;

use super::{EXT, SLOT, Site, array, at, payload_json, trigger};
use crate::Diagnostic;
use crate::inherited_rules::RuleContracts;

const NOT_APPLIED: &str = "law.validation.invalid_document";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LawReach {
    EverySave,
    OverLinks,
    Nowhere(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandingLaw {
    pub artifact_id: String,
    pub law_id: String,
    pub pointer: String,
    pub reach: LawReach,
}

fn stated(payload: &Value, name: &str) -> bool {
    match payload.get(name) {
        None | Some(Value::Null) => false,
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Object(_)) => true,
    }
}

struct Reads {
    links: bool,
    settings: bool,
}

fn reads(program: &CoreProgram, owner: &str, rules: &RuleContracts) -> Reads {
    let links = program
        .read_paths()
        .iter()
        .any(|path| !path.hops.is_empty() || rules.names_link(owner, path.property.as_str()));
    let mut found = Reads {
        links,
        settings: false,
    };
    program.each_op(&mut |op| {
        found.links |= matches!(op, Op::Tally { .. } | Op::ListQuery { .. });
        found.settings |= matches!(op, Op::ReadSetting { .. });
    });
    found
}

fn named_rule(payload: &Value, rules: &RuleContracts) -> Result<(), String> {
    for part in ["condition", "timing", "exceptions"] {
        if stated(payload, part) {
            return Err(format!(
                "it states a {part}, which the rule it refers to can't carry"
            ));
        }
    }
    let modality = at(payload, "/modality");
    if at(modality, "/kind").as_str().or_else(|| modality.as_str()) != Some("always") {
        return Err("a law that refers to a rule has to hold always".to_owned());
    }
    let response = at(payload, "/response");
    let (Some(owner), Some(id)) = (
        at(response, "/objectType").as_str(),
        at(response, "/invariantId").as_str(),
    ) else {
        return Err("it doesn't say which rule of which type it refers to".to_owned());
    };
    if at(payload, "/subject").as_str() != Some(owner) {
        return Err(format!(
            "its subject isn't {owner}, whose rule it refers to"
        ));
    }
    let held: Vec<&Invariant> = rules.rules_named(owner, id);
    if held.is_empty() {
        return Err(format!("{owner} has no rule {id:?}"));
    }
    for rule in held {
        if !rule.classification.is_integrity() {
            return Err(format!("the rule {id:?} of {owner} doesn't refuse a save"));
        }
        let reads = reads(&rule.rule.program, owner, rules);
        if reads.links || reads.settings {
            return Err(format!(
                "the rule {id:?} of {owner} reads more than the record itself"
            ));
        }
    }
    Ok(())
}

fn own_program(payload: &Value, rules: &RuleContracts) -> LawReach {
    let owner = at(payload, "/subject").as_str().unwrap_or_default();
    let condition = payload.get("condition").filter(|held| !held.is_null());
    let programs = [Some(at(payload, "/response/expression")), condition];
    let mut links = false;
    for program in programs.into_iter().flatten() {
        match serde_json::from_value::<CoreProgram>(program.clone()) {
            Ok(program) => links |= reads(&program, owner, rules).links,
            Err(error) => {
                return LawReach::Nowhere(format!("its expression can't be read: {error}"));
            }
        }
    }
    if links {
        LawReach::OverLinks
    } else {
        LawReach::Nowhere(format!(
            "it reads one record only. Declare it in the invariants of {owner:?} and let the law refer to that rule"
        ))
    }
}

fn of_document(payload: &Value, rules: &RuleContracts) -> LawReach {
    match at(payload, "/response/kind").as_str() {
        Some("invariant") => match named_rule(payload, rules) {
            Ok(()) => LawReach::EverySave,
            Err(reason) => LawReach::Nowhere(reason),
        },
        Some("predicate") => own_program(payload, rules),
        Some(_) | None => LawReach::Nowhere("it states no expression and no rule".to_owned()),
    }
}

fn unattached(artifact: &ArtifactEnvelope, payload: &Value) -> Vec<StandingLaw> {
    let law = |pointer: String, law: &Value, reason: &str| StandingLaw {
        artifact_id: artifact.artifact_id.clone(),
        law_id: at(law, "/ruleId").as_str().unwrap_or_default().to_owned(),
        pointer,
        reach: LawReach::Nowhere(reason.to_owned()),
    };
    let extension = at(payload, EXT);
    let carried = array(at(extension, "/definitions")).iter().enumerate();
    let mut found: Vec<StandingLaw> = carried
        .filter_map(|(index, definition)| Some((index, definition.get("law")?)))
        .map(|(index, held)| {
            law(
                format!("{SLOT}/definitions/{index}/law"),
                held,
                "it belongs to no object type of its own domain. State it on the type it is about",
            )
        })
        .collect();
    let on_type = at(payload, "/objectType").is_object();
    let listed = array(at(extension, "/laws")).iter().enumerate();
    found.extend(
        listed
            .filter(|(_, held)| !on_type || trigger(held).is_empty())
            .map(|(index, held)| {
                law(
                    format!("{SLOT}/laws/{index}"),
                    held,
                    "no record that is saved starts it. Give its slice the record as the trigger",
                )
            }),
    );
    found
}

pub(crate) fn of_artifacts<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
    rules: &RuleContracts,
) -> Vec<StandingLaw> {
    let mut found = Vec::new();
    for artifact in artifacts {
        let payload = payload_json(artifact);
        if artifact.kind() == ArtifactKind::Law {
            let id = at(&payload, "/id").as_str();
            found.push(StandingLaw {
                artifact_id: artifact.artifact_id.clone(),
                law_id: id.unwrap_or(&artifact.artifact_id).to_owned(),
                pointer: "/payload/response".to_owned(),
                reach: of_document(&payload, rules),
            });
        }
        found.extend(unattached(artifact, &payload));
    }
    found
}

#[must_use]
pub fn standing_laws(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<StandingLaw> {
    let rules = RuleContracts::readable(base.iter().chain(artifacts));
    let own: BTreeSet<&str> = artifacts
        .iter()
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    let below = base
        .iter()
        .filter(|artifact| !own.contains(artifact.artifact_id.as_str()));
    of_artifacts(artifacts.iter().chain(below), &rules)
}

pub(crate) fn check(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let documents = artifacts
        .iter()
        .any(|artifact| artifact.kind() == ArtifactKind::Law);
    let rules = if documents {
        RuleContracts::readable(base.iter().chain(artifacts))
    } else {
        RuleContracts::default()
    };
    let mut out = Vec::new();
    for law in of_artifacts(artifacts, &rules) {
        if let LawReach::Nowhere(reason) = law.reach {
            let mut site = Site {
                artifact: &law.artifact_id,
                out: &mut out,
            };
            site.push(
                NOT_APPLIED,
                &law.pointer,
                format!("the law {:?} would never be applied: {reason}", law.law_id),
            );
        }
    }
    out
}
