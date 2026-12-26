use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactKind};
use serde_json::Value;

use crate::obligations::prove::law::{Declaration, declarations};
use crate::v2_ext::{EXT, SLOT, payload_json};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Owner {
    Object(String),
    Artifact(String),
}

impl Owner {
    pub(super) fn object(&self) -> Option<&str> {
        if let Self::Object(name) = self {
            Some(name)
        } else {
            None
        }
    }
}

pub(super) struct Effective {
    pub(super) artifact: String,
    pub(super) laws: BTreeMap<String, Option<Declaration>>,
}

pub(super) fn effective_laws(artifacts: &[ArtifactEnvelope]) -> BTreeMap<Owner, Effective> {
    let mut owners = BTreeMap::new();
    let mut parents = BTreeMap::new();
    let mut sets = BTreeMap::new();
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Entity)
    {
        let payload = payload_json(artifact);
        let Some(name) = payload.pointer("/objectType/name").and_then(Value::as_str) else {
            continue;
        };
        let owner = Owner::Object(name.to_owned());
        owners.insert(artifact.artifact_id.as_str(), owner.clone());
        if let Some(parent) = payload
            .pointer("/objectType/extends")
            .and_then(Value::as_str)
            .or_else(|| payload.pointer(EXT)?.pointer("/object/extends")?.as_str())
        {
            parents.insert(owner.clone(), Owner::Object(parent.to_owned()));
        }
        sets.insert(
            owner,
            Effective {
                artifact: artifact.artifact_id.clone(),
                laws: BTreeMap::new(),
            },
        );
    }
    for ((artifact, id), law) in declarations(artifacts) {
        let owner = owners
            .get(artifact.as_str())
            .cloned()
            .unwrap_or_else(|| Owner::Artifact(artifact.clone()));
        let set = sets.entry(owner).or_insert_with(|| Effective {
            artifact,
            laws: BTreeMap::new(),
        });
        set.laws
            .entry(id)
            .and_modify(|previous| *previous = None)
            .or_insert(law);
    }
    let mut inherited = Vec::new();
    for child in parents.keys() {
        let Owner::Object(name) = child else { continue };
        let Some(own) = sets.get(child) else { continue };
        let mut ids: BTreeSet<_> = own.laws.keys().collect();
        let mut seen = BTreeSet::from([child]);
        let mut at = child;
        while let Some(parent) = parents.get(at).filter(|p| seen.insert(*p)) {
            let Some(ancestor) = sets.get(parent) else {
                break;
            };
            for (id, law) in &ancestor.laws {
                if law
                    .as_ref()
                    .is_some_and(|decl| !decl.pointer.starts_with(SLOT))
                    || !ids.insert(id)
                {
                    continue;
                }
                let mut effective = law.clone();
                if let Some(decl) = &mut effective {
                    decl.pointer = "/payload/objectType".into();
                    if let Owner::Object(from) = parent
                        && decl.source.pointer("/slice/0/key").and_then(Value::as_str)
                            == Some("triggerObject")
                        && let Some(target) = decl.source.pointer_mut("/slice/0/objectType")
                        && target.as_str() == Some(from.as_str())
                    {
                        *target = Value::String(name.clone());
                    }
                }
                inherited.push((child.clone(), id.clone(), effective));
            }
            at = parent;
        }
    }
    for (child, id, law) in inherited {
        if let Some(set) = sets.get_mut(&child) {
            set.laws.insert(id, law);
        }
    }
    sets
}
