use std::collections::BTreeSet;

use norn_ir::v2::core::{CoreProgram, Op};
use norn_ir::{ArtifactEnvelope, ArtifactKind, Invariant, LinkId, ObjectTypeName};
use serde_json::Value;

use super::codes::LAW_NOT_APPLIED;
use super::law_flow::{TypesByKind, linked_reads};
use super::{EXT, SLOT, Site, array, at, laws, payload_json, trigger};
use crate::Diagnostic;
use crate::inherited_rules::RuleContracts;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LawReach {
    EverySave,
    EveryAction,
    Unused,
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

#[derive(Clone, Copy)]
struct Contracts<'a> {
    rules: &'a RuleContracts,
    types: &'a TypesByKind,
}

struct Reads {
    beyond_record: bool,
    whole_link: bool,
    collections: bool,
}

fn reads(program: &CoreProgram, owner: &str, rules: &RuleContracts) -> Reads {
    let paths = program.read_paths();
    let mut found = Reads {
        beyond_record: paths.iter().any(|path| !path.hops.is_empty()),
        whole_link: paths
            .iter()
            .any(|path| path.hops.is_empty() && rules.names_link(owner, path.property.as_str())),
        collections: false,
    };
    program.each_op(&mut |op| {
        found.collections |= matches!(op, Op::Tally { .. } | Op::ListQuery { .. });
        found.beyond_record |= matches!(op, Op::ReadSetting { .. });
    });
    found
}

fn without_link(program: &CoreProgram, owner: &str, known: Contracts<'_>) -> Option<String> {
    let owner = ObjectTypeName(owner.to_owned());
    let target = |from: &ObjectTypeName, link: &LinkId| {
        let target = known.rules.link_target(from, link.as_str())?;
        Some(ObjectTypeName(target.to_owned()))
    };
    let types = known.types.get(&owner).into_iter().flatten();
    types
        .filter(|held| {
            linked_reads(program, held, known.types, &target)
                .iter()
                .any(|(_, stages)| stages.is_none())
        })
        .map(|held| held.as_str().to_owned())
        .next()
}

fn through_several(program: &CoreProgram, owner: &str, known: Contracts<'_>) -> Option<String> {
    let owner = ObjectTypeName(owner.to_owned());
    let target = |from: &ObjectTypeName, link: &LinkId| {
        let target = known.rules.link_target(from, link.as_str())?;
        Some(ObjectTypeName(target.to_owned()))
    };
    let leads_to_several = |from: &ObjectTypeName, link: &LinkId| {
        let mut roles = known.rules.roles_of(from).into_iter();
        roles.any(|(_, role)| role.id == link.as_str() && role.to_many)
    };
    for held in known.types.get(&owner).into_iter().flatten() {
        for (path, stages) in linked_reads(program, held, known.types, &target) {
            let starts = std::iter::once(BTreeSet::from([held.clone()]));
            let starts = starts.chain(stages.unwrap_or_default());
            for (from, link) in starts.zip(&path.hops) {
                if let Some(from) = from.iter().find(|from| leads_to_several(from, link)) {
                    return Some(format!("{}.{}", from.as_str(), link.as_str()));
                }
            }
        }
    }
    None
}

fn named_rule(payload: &Value, known: Contracts<'_>) -> Result<LawReach, String> {
    let rules = known.rules;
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
    let held: Vec<(&str, &Invariant)> = rules.rules_named(owner, id);
    if held.is_empty() {
        return Err(format!("{owner} has no rule {id:?}"));
    }
    let mut reach = LawReach::EverySave;
    for (holder, rule) in held {
        if !rule.classification.is_integrity() {
            return Err(format!("the rule {id:?} of {owner} doesn't refuse a save"));
        }
        if !rule.rule.params.is_empty() {
            return Err(format!("the rule {id:?} of {owner} takes parameters"));
        }
        let program = &rule.rule.program;
        let reads = reads(program, owner, rules);
        if reads.collections || reads.whole_link {
            return Err(format!(
                "the rule {id:?} of {owner} reads more than fields of single records"
            ));
        }
        if !reads.beyond_record {
            continue;
        }
        if !rules.is_interface(holder) {
            return Err(format!(
                "the rule {id:?} reads more than the record itself, so it has to be stated on an interface and not on {holder}"
            ));
        }
        if let Some(held) = without_link(program, owner, known) {
            return Err(format!(
                "the rule {id:?} of {owner} reads through a link that {held} doesn't lead on"
            ));
        }
        if let Some(link) = through_several(program, owner, known) {
            return Err(format!(
                "the rule {id:?} of {owner} reads through {link}, which can lead to several records"
            ));
        }
        reach = LawReach::EveryAction;
    }
    let kinds = known.types.get(&ObjectTypeName(owner.to_owned()));
    if rules.is_interface(owner) && kinds.is_none_or(BTreeSet::is_empty) {
        reach = LawReach::Unused;
    }
    Ok(reach)
}

fn own_program(payload: &Value, rules: &RuleContracts) -> LawReach {
    let owner = at(payload, "/subject").as_str().unwrap_or_default();
    let condition = payload.get("condition").filter(|held| !held.is_null());
    let programs = [Some(at(payload, "/response/expression")), condition];
    for program in programs.into_iter().flatten() {
        if let Err(error) = serde_json::from_value::<CoreProgram>(program.clone()) {
            return LawReach::Nowhere(format!("its expression can't be read: {error}"));
        }
    }
    match super::list_laws::of_document(payload, rules) {
        Some(Ok(true)) => LawReach::EveryAction,
        Some(Ok(false)) => LawReach::Unused,
        Some(Err(reason)) => LawReach::Nowhere(reason),
        None => LawReach::Nowhere(format!(
            "it reads single records only. Declare it in the invariants of {owner:?} and let the law refer to that rule"
        )),
    }
}

fn of_document(payload: &Value, known: Contracts<'_>) -> LawReach {
    match at(payload, "/response/kind").as_str() {
        Some("invariant") => named_rule(payload, known).unwrap_or_else(LawReach::Nowhere),
        Some("predicate") => own_program(payload, known.rules),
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

fn through_links(payload: &Value) -> impl Iterator<Item = (String, Value, CoreProgram)> {
    let own = laws(payload).into_iter();
    let own = own.filter(|(_, law)| !trigger(law).is_empty());
    own.chain(of_interface(payload))
        .filter_map(|(pointer, law)| {
            let program = at(&law, "/program").clone();
            let program = serde_json::from_value::<CoreProgram>(program).ok()?;
            let mut paths = program.read_paths().into_iter();
            let linked = paths.any(|path| !path.hops.is_empty());
            linked.then_some((pointer, law, program))
        })
}

fn of_interface(payload: &Value) -> impl Iterator<Item = (String, Value)> {
    let rules = array(at(payload, "/interface/invariants")).iter();
    let refuses = |rule: &Value| at(rule, "/classification").as_str() == Some("integrity");
    let rules = rules.enumerate().filter(move |(_, rule)| refuses(rule));
    rules.map(|(index, rule)| {
        let pointer = format!("/payload/interface/invariants/{index}/rule");
        (pointer, at(rule, "/rule").clone())
    })
}

fn leading_nowhere(
    artifact: &ArtifactEnvelope,
    payload: &Value,
    known: Contracts<'_>,
) -> Vec<StandingLaw> {
    let mut named = ["/objectType/name", "/interface/name"].into_iter();
    let Some(owner) = named.find_map(|name| at(payload, name).as_str()) else {
        return Vec::new();
    };
    through_links(payload)
        .filter_map(|(pointer, law, program)| {
            let held = without_link(&program, owner, known)?;
            Some(StandingLaw {
                artifact_id: artifact.artifact_id.clone(),
                law_id: at(&law, "/ruleId").as_str().unwrap_or_default().to_owned(),
                pointer,
                reach: LawReach::Nowhere(format!(
                    "it reads through a link that {held} doesn't lead on"
                )),
            })
        })
        .collect()
}

fn whole_law(artifact: &ArtifactEnvelope, payload: &Value, known: Contracts<'_>) -> StandingLaw {
    let id = at(payload, "/id").as_str();
    StandingLaw {
        artifact_id: artifact.artifact_id.clone(),
        law_id: id.unwrap_or(&artifact.artifact_id).to_owned(),
        pointer: "/payload/response".to_owned(),
        reach: of_document(payload, known),
    }
}

pub(crate) fn of_artifacts<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
    rules: &RuleContracts,
) -> Vec<StandingLaw> {
    let types = rules.types_by_kind();
    let known = Contracts {
        rules,
        types: &types,
    };
    let mut found = Vec::new();
    for artifact in artifacts {
        let payload = payload_json(artifact);
        if artifact.kind() == ArtifactKind::Law {
            found.push(whole_law(artifact, &payload, known));
        }
        found.extend(unattached(artifact, &payload));
        found.extend(leading_nowhere(artifact, &payload, known));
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
    let below: Vec<&ArtifactEnvelope> = base
        .iter()
        .filter(|artifact| !own.contains(artifact.artifact_id.as_str()))
        .collect();
    let mut found = of_artifacts(artifacts, &rules);
    if below.is_empty() {
        return found;
    }
    let types = rules.types_by_kind();
    let stated: BTreeSet<ObjectTypeName> = artifacts
        .iter()
        .filter_map(|artifact| {
            let payload = payload_json(artifact);
            let name = at(&payload, "/objectType/name").as_str()?;
            Some(ObjectTypeName(name.to_owned()))
        })
        .collect();
    let about_these: BTreeSet<&str> = below
        .iter()
        .filter(|artifact| {
            let payload = payload_json(artifact);
            let subject = at(&payload, "/subject").as_str().unwrap_or_default();
            let held = types.get(&ObjectTypeName(subject.to_owned()));
            held.is_some_and(|held| !held.is_disjoint(&stated))
        })
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    let alone = of_artifacts(below.iter().copied(), &RuleContracts::readable(base));
    found.extend(
        of_artifacts(below.iter().copied(), &rules)
            .into_iter()
            .filter(|law| {
                matches!(law.reach, LawReach::Nowhere(_))
                    || about_these.contains(law.artifact_id.as_str())
                    || !alone.contains(law)
            }),
    );
    found
}

#[must_use]
pub fn never_applied(
    artifacts: &[ArtifactEnvelope],
    installed: &[ArtifactEnvelope],
) -> Vec<String> {
    let nowhere = |laws: Vec<StandingLaw>| {
        laws.into_iter().filter_map(|law| match law.reach {
            LawReach::Nowhere(reason) => {
                Some((law.artifact_id, format!("{}: {reason}", law.law_id)))
            }
            LawReach::EverySave | LawReach::EveryAction | LawReach::Unused => None,
        })
    };
    let found: Vec<(String, String)> = nowhere(standing_laws(artifacts, &[])).collect();
    if found.is_empty() {
        return Vec::new();
    }
    let untouched = |id: &str| {
        let mut held = artifacts
            .iter()
            .filter(|artifact| artifact.artifact_id == id);
        held.all(|artifact| installed.contains(artifact))
    };
    let known: BTreeSet<(String, String)> = nowhere(standing_laws(installed, &[])).collect();
    found
        .into_iter()
        .filter(|law| !known.contains(law) || !untouched(&law.0))
        .map(|(_, reason)| reason)
        .collect()
}

pub(crate) fn check(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let follows_links = artifacts.iter().any(|artifact| {
        let payload = payload_json(artifact);
        let linked = through_links(&payload).next().is_some();
        linked || artifact.kind() == ArtifactKind::Law
    });
    let rules = if follows_links {
        RuleContracts::readable(base.iter().chain(artifacts))
    } else {
        RuleContracts::default()
    };
    let mut out = check_base(artifacts, base);
    for law in of_artifacts(artifacts, &rules) {
        if let LawReach::Nowhere(reason) = law.reach {
            let mut site = Site {
                artifact: &law.artifact_id,
                out: &mut out,
            };
            site.push(
                LAW_NOT_APPLIED,
                &law.pointer,
                format!("the law {:?} would never be applied: {reason}", law.law_id),
            );
        }
    }
    out
}

fn check_base(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let own: BTreeSet<&str> = artifacts
        .iter()
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    let changes_types = artifacts
        .iter()
        .any(|artifact| artifact.kind() == ArtifactKind::Entity);
    let stated: Vec<(&ArtifactEnvelope, Value)> = base
        .iter()
        .filter(|held| !own.contains(held.artifact_id.as_str()))
        .filter(|held| {
            held.kind() == ArtifactKind::Law || changes_types && held.kind() == ArtifactKind::Entity
        })
        .map(|held| (held, payload_json(held)))
        .filter(|(held, payload)| {
            held.kind() == ArtifactKind::Law || through_links(payload).next().is_some()
        })
        .collect();
    if stated.is_empty() || artifacts.is_empty() {
        return Vec::new();
    }
    let nowhere = |rules: &RuleContracts| {
        let types = rules.types_by_kind();
        let known = Contracts {
            rules,
            types: &types,
        };
        let laws = stated.iter().flat_map(|(held, payload)| {
            if held.kind() == ArtifactKind::Law {
                vec![whole_law(held, payload, known)]
            } else {
                leading_nowhere(held, payload, known)
            }
        });
        laws.filter(|law| matches!(law.reach, LawReach::Nowhere(_)))
            .collect::<Vec<_>>()
    };
    let broken = nowhere(&RuleContracts::readable(base.iter().chain(artifacts)));
    if broken.is_empty() {
        return Vec::new();
    }
    let before: BTreeSet<(String, String)> = nowhere(&RuleContracts::readable(base))
        .into_iter()
        .map(|law| (law.artifact_id, law.pointer))
        .collect();
    let mut out = Vec::new();
    for law in broken {
        let LawReach::Nowhere(reason) = law.reach else {
            continue;
        };
        if before.contains(&(law.artifact_id.clone(), law.pointer.clone())) {
            continue;
        }
        let mut site = Site {
            artifact: &law.artifact_id,
            out: &mut out,
        };
        site.push(
            LAW_NOT_APPLIED,
            &law.pointer,
            format!(
                "the law {:?} could no longer be applied with these definitions: {reason}",
                law.law_id
            ),
        );
    }
    out
}
