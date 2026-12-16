#![doc = " The `norn.normative/1.0.0` slot of an admitted `EntityIR` v2 object type:"]
#![doc = " the obligations, prohibitions and permissions declared over a type."]
#![doc = ""]
#![doc = " A cell binds every carrier's norms when it binds the v2 policy its actions"]
#![doc = " commit under, and refuses the definitions when a slot has another version,"]
#![doc = " sits on an entity without an object type, does not decode, or holds a norm"]
#![doc = " not grounded in its carrier and in an object type of the same set. The"]
#![doc = " kernel never commits under norms it cannot attribute."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactKind, JsonValue, ObjectTypeName};
use serde::Deserialize;
use serde::de::IntoDeserializer;

#[doc = " The one normative slot version the kernel reads."]
pub const NORMATIVE_SLOT: &str = "norn.normative/1.0.0";
const NORMATIVE_FAMILY: &str = "norn.normative/";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NormEntry {
    law: NormLaw,
    source: NormSource,
    #[serde(default)]
    exceptions: Vec<JsonValue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NormLaw {
    id: String,
    subject: String,
    scope: NormScope,
    #[serde(default)]
    exceptions: Vec<JsonValue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NormScope {
    object_types: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NormSource {
    artifact_id: String,
    pointer: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Carrier {
    #[serde(default)]
    object_type: Option<Named>,
    #[serde(default)]
    extensions: BTreeMap<String, JsonValue>,
}

#[derive(Deserialize)]
struct Named {
    name: ObjectTypeName,
}

#[doc = " Bind every norm the entity artifacts of `artifacts` carry."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Another normative slot version, a slot on an entity without an object"]
#[doc = " type, a slot that does not decode, or a norm whose source is not its"]
#[doc = " carrier, whose scope is not exactly its subject, whose subject is not an"]
#[doc = " object type of `artifacts`, or whose exceptions have two homes."]
pub fn bind_norms(artifacts: &[ArtifactEnvelope]) -> Result<(), String> {
    let mut types = BTreeSet::new();
    let mut subjects = Vec::new();
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Entity)
    {
        let id = artifact.artifact_id.as_str();
        let carrier = Carrier::deserialize(artifact.payload.to_json_value().into_deserializer())
            .map_err(|e: serde::de::value::Error| format!("{id}: {e}"))?;
        types.extend(
            carrier
                .object_type
                .as_ref()
                .map(|object| object.name.clone()),
        );
        if let Some(other) = carrier
            .extensions
            .keys()
            .find(|key| key.starts_with(NORMATIVE_FAMILY) && key.as_str() != NORMATIVE_SLOT)
        {
            return Err(format!("{id}: unsupported normative slot {other}"));
        }
        let Some(slot) = carrier.extensions.get(NORMATIVE_SLOT) else {
            continue;
        };
        if carrier.object_type.is_none() {
            return Err(format!("{id}: a normative slot needs an object type"));
        }
        let norms: Vec<NormEntry> = Vec::<NormEntry>::deserialize(slot.clone().into_deserializer())
            .map_err(|e: serde::de::value::Error| format!("{id}: {e}"))?;
        let base = format!(
            "/payload/extensions/{}",
            NORMATIVE_SLOT.replace('~', "~0").replace('/', "~1")
        );
        for (index, norm) in norms.iter().enumerate() {
            let law = &norm.law;
            let two_exception_homes = !norm.exceptions.is_empty() && !law.exceptions.is_empty();
            if norm.source.artifact_id != id
                || norm.source.pointer != format!("{base}/{index}")
                || law.scope.object_types != [law.subject.clone()]
                || two_exception_homes
            {
                return Err(format!(
                    "{id}: norm {} is not grounded in its carrier",
                    law.id
                ));
            }
            subjects.push((id, law.subject.clone()));
        }
    }
    match subjects
        .into_iter()
        .find(|(_, subject)| !types.contains(&ObjectTypeName(subject.clone())))
    {
        Some((id, subject)) => Err(format!(
            "{id}: normative subject {subject} is not installed"
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "fixed normative fixtures"
)]
mod tests {
    use serde_json::{Value, json};

    const NORM: &str = r#"{"law":{"lawVersion":"0.1","id":"erpnext.SalesOrder.paid","owner":"erpnext","severity":"error","rationale":"Ship paid orders","provenance":{"source":"authoring_sdk"},"scope":{"root":{"kind":"app","id":"erpnext"},"objectTypes":["erpnext.SalesOrder"]},"subject":"erpnext.SalesOrder","modality":{"kind":"always"},"response":{"kind":"predicate","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"self","property":"paid"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}}}},"modality":"obligation","authorityId":"board","authorityVersion":"1","source":{"artifactId":"erpnext.SalesOrder.entity","pointer":"/payload/extensions/norn.normative~11.0.0/0"}}"#;

    #[test]
    fn the_kernel_binds_only_norms_grounded_in_installed_types() {
        norn_testkit::finite::check_property(
            ["erpnext.Gone", "erpnext.Missing", "erpnext.None"],
            |missing| {
                let (slot, gone) = (super::NORMATIVE_SLOT, json!([missing]));
                for (slot, edits, binds) in [
                    (slot, json!({}), true),
                    ("norn.normative/2.0.0", json!({}), false),
                    (slot, json!({"/source/pointer": "/x"}), false),
                    (
                        slot,
                        json!({"/source/artifactId": "erpnext.Other.entity"}),
                        false,
                    ),
                    (slot, json!({"/law/scope/objectTypes": []}), false),
                    (
                        slot,
                        json!({"/law/subject": missing, "/law/scope/objectTypes": gone}),
                        false,
                    ),
                    (slot, json!({"/law": 1}), false),
                ] {
                    let mut norm: Value = serde_json::from_str(NORM).expect("norm");
                    for (pointer, value) in edits.as_object().expect("edits") {
                        *norm.pointer_mut(pointer).expect("pointer") = value.clone();
                    }
                    let entities = include_str!("../../../fixtures/law-ir/entities.json");
                    let mut set: Value = serde_json::from_str(entities).expect("entities");
                    set[0]["payload"]["extensions"][slot] = json!([norm]);
                    let set = serde_json::from_value::<Vec<_>>(set).expect("envelopes");
                    assert_eq!(super::bind_norms(&set).is_ok(), binds, "{slot} {edits}");
                }
            },
        );
    }
}
