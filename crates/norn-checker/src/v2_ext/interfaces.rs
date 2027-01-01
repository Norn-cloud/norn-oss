use std::collections::{BTreeMap, BTreeSet};

use norn_ir::marking_wire::texts;
use norn_ir::{ArtifactEnvelope, Invariant};
use serde_json::Value;

use super::{EXT, SLOT, Site, array, at, codes, payload_json};
use crate::Diagnostic;

#[derive(Default)]
struct Lineage<'a>(BTreeMap<&'a str, Vec<&'a str>>);

impl<'a> Lineage<'a> {
    fn interfaces(payloads: impl Iterator<Item = &'a Value>) -> Self {
        let mut known = Self::default();
        for interface in payloads.map(|payload| at(payload, "/interface")) {
            if let Some(name) = at(interface, "/name").as_str() {
                let parents = array(at(interface, "/extends"));
                known.add(name, parents.iter().filter_map(Value::as_str));
            }
        }
        known
    }

    fn types(payloads: &'a [Value]) -> Self {
        let mut known = Self::default();
        for (name, object, form) in objects(payloads) {
            let parents = [object, form].map(|stated| at(stated, "/extends"));
            known.add(name, parents.into_iter().filter_map(Value::as_str));
        }
        known
    }

    fn add(&mut self, name: &'a str, parents: impl Iterator<Item = &'a str>) {
        self.0.entry(name).or_default().extend(parents);
    }

    fn reaches(&self, from: &str, wanted: impl Fn(&str) -> bool) -> bool {
        let mut seen = BTreeSet::new();
        let mut pending = vec![from];
        while let Some(next) = pending.pop() {
            if wanted(next) {
                return true;
            }
            if seen.insert(next) {
                pending.extend(self.0.get(next).into_iter().flatten().copied());
            }
        }
        false
    }
}

fn objects(payloads: &[Value]) -> impl Iterator<Item = (&str, &Value, &Value)> {
    payloads.iter().filter_map(|payload| {
        let object = at(payload, "/objectType");
        let form = at(at(payload, EXT), "/object");
        Some((at(object, "/name").as_str()?, object, form))
    })
}

struct Fault<'a> {
    artifact: &'a str,
    owner: &'a str,
    pointer: String,
    message: String,
}

fn faults<'a>(
    candidates: impl Iterator<Item = (&'a ArtifactEnvelope, &'a Value)>,
    known: &Lineage<'_>,
) -> Vec<Fault<'a>> {
    let mut found = Vec::new();
    for (artifact, payload) in candidates {
        let id = artifact.artifact_id.as_str();
        let mut fault = |owner: &'a str, pointer: String, message: String| {
            found.push(Fault {
                artifact: id,
                owner,
                pointer,
                message,
            });
        };
        let listed = array(at(at(payload, EXT), "/object/implements"));
        for (index, name) in listed.iter().enumerate() {
            if let Some(name) = name.as_str().filter(|name| !known.0.contains_key(name)) {
                fault(
                    at(payload, "/objectType/name").as_str().unwrap_or(id),
                    format!("{SLOT}/object/implements/{index}"),
                    format!(
                        "/object/implements/{index}: the norn.v2 form of {id} names {name:?}, which isn't a declared interface. No law of {name:?} applies through this list until this is corrected"
                    ),
                );
            }
        }
        let interface = at(payload, "/interface");
        let Some(own) = at(interface, "/name").as_str() else {
            continue;
        };
        for (index, parent) in array(at(interface, "/extends")).iter().enumerate() {
            let Some(parent) = parent.as_str() else {
                continue;
            };
            let what = if !known.0.contains_key(parent) {
                "which isn't a declared interface. No law of it applies through this list until this is corrected"
            } else if known.reaches(parent, |name| name == own) {
                "which leads back to it"
            } else {
                continue;
            };
            fault(
                own,
                format!("/payload/interface/extends/{index}"),
                format!("/interface/extends/{index}: {id} extends {parent:?}, {what}"),
            );
        }
        for (index, law) in array(at(interface, "/invariants")).iter().enumerate() {
            if let Ok(law) = serde_json::from_value::<Invariant>(law.clone())
                && !law.governs(own)
            {
                fault(
                    own,
                    format!("/payload/interface/invariants/{index}"),
                    format!(
                        "/interface/invariants/{index}: the law {:?} of {id} can't be applied. Its rule needs the id of the law, and a slice that is empty or holds only the record itself, as \"self\" of {own}",
                        law.id.as_str()
                    ),
                );
            }
        }
    }
    found
}

fn emit_faults(found: Vec<Fault<'_>>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for fault in found {
        let mut site = Site {
            artifact: fault.artifact,
            out: &mut out,
        };
        site.push(codes::DEFINITION_UNREADABLE, &fault.pointer, fault.message);
    }
    out
}

pub(crate) fn check_declared(
    declared: &[(&ArtifactEnvelope, Value)],
    candidate_start: usize,
) -> Vec<Diagnostic> {
    let submitted = declared.get(candidate_start..).unwrap_or(&[]);
    let known = Lineage::interfaces(declared.iter().map(|(_, payload)| payload));
    emit_faults(faults(
        submitted
            .iter()
            .map(|(artifact, payload)| (*artifact, payload)),
        &known,
    ))
}

pub(crate) fn check_with_candidates(
    candidates: &[(&ArtifactEnvelope, Value)],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let has_relevant = candidates.iter().any(|(_, payload)| {
        !array(at(at(payload, EXT), "/object/implements")).is_empty()
            || at(payload, "/interface/name").is_string()
    });
    if !has_relevant {
        return Vec::new();
    }
    let base_payloads: Vec<Value> = base
        .iter()
        .filter(|artifact| artifact.payload.as_object_map().contains_key("interface"))
        .map(payload_json)
        .collect();
    let known = Lineage::interfaces(
        candidates
            .iter()
            .map(|(_, payload)| payload)
            .chain(&base_payloads),
    );
    emit_faults(faults(
        candidates
            .iter()
            .map(|(artifact, payload)| (*artifact, payload)),
        &known,
    ))
}

#[must_use]
pub fn affected_types(artifacts: &[ArtifactEnvelope]) -> BTreeMap<String, Vec<String>> {
    let payloads: Vec<Value> = artifacts.iter().map(payload_json).collect();
    let known = Lineage::interfaces(payloads.iter());
    let types = Lineage::types(&payloads);
    let mut affected = BTreeMap::new();
    for fault in faults(artifacts.iter().zip(&payloads), &known) {
        let mut users = BTreeSet::from([fault.owner]);
        for (name, object, form) in objects(&payloads) {
            let mut listed = BTreeSet::new();
            for stated in [object, form] {
                texts(at(stated, "/implements"), &mut listed);
            }
            if listed
                .into_iter()
                .any(|listed| known.reaches(listed, |name| name == fault.owner))
            {
                users.insert(name);
            }
        }
        let named = types
            .0
            .keys()
            .filter(|name| types.reaches(name, |parent| users.contains(parent)))
            .map(|name| (*name).to_owned())
            .collect();
        affected.insert(fault.message, named);
    }
    affected
}
